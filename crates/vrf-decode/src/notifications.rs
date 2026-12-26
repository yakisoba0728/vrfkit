//! Complete character halo and timed-bomb notification calls. The caller
//! checks the branch, function and parameter group before using the code.

use crate::wire;
use vrf_bitio::{BitError, BitReader};

/// A notification with one optional numeric parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Notification {
    UpdateHalosEvent,
    MulticastBeep,
}

/// The entire notification is refused on any failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] BitError),
    #[error("invalid notification framing or argument width")]
    Framing,
    #[error("unmeasured notification code")]
    Value,
}

impl Notification {
    /// The parameter width when present, excluding all framing.
    #[must_use]
    pub const fn width(self) -> u8 {
        match self {
            Self::UpdateHalosEvent => 7,
            Self::MulticastBeep => 3,
        }
    }

    // Numeric sets measured on the complete calls. A wider bit field
    // alone does not establish any other code or its meaning.
    fn measured(self, code: u8) -> bool {
        match self {
            Self::UpdateHalosEvent => matches!(code, 4 | 6 | 7 | 9 | 10 | 14..=18
                    | 35 | 36 | 39 | 41..=45 | 58 | 61 | 64 | 66 | 75 | 80 | 81
                    | 83 | 85..=88 | 96 | 97),
            Self::MulticastBeep => (1..=4).contains(&code),
        }
    }

    /// Decode the clear prefix through the final zero handle. A complete
    /// nine-bit call without a parameter returns `None`. Never infer a
    /// default value or a label for the transmitted code.
    pub fn decode_rpc(self, mut r: BitReader<'_>) -> Result<Option<u8>, Error> {
        if r.read_bit()? {
            return Err(Error::Framing);
        }
        let action = match r.read_u8()? {
            0 => None,
            2 => {
                // One-based handle 1, encoded in a single packed group.
                wire::expect_small(&mut r, self.width(), Error::Framing)?;
                let code = r.read_bits(self.width().into())? as u8;
                wire::expect_small(&mut r, 0, Error::Framing)?;
                if !self.measured(code) {
                    return Err(Error::Value);
                }
                Some(code)
            }
            _ => return Err(Error::Framing),
        };
        r.at_end().then_some(action).ok_or(Error::Framing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Notification::*;
    use vrf_testkit::{BitWrite, BitWriter};

    fn call(kind: Notification, value: Option<u8>) -> BitWriter {
        let mut w = BitWriter::new();
        w.bit(false);
        if let Some(v) = value {
            let width = u32::from(kind.width());
            w.int_packed(1).int_packed(width).bits(v.into(), width);
        }
        w.int_packed(0);
        w
    }

    fn read(kind: Notification, call: &[bool], start: u32) -> Result<Option<u8>, Error> {
        let mut w = BitWriter::new();
        w.bits(0xff, start).extend_bits(call).u8(0xff);
        let (raw, _) = w.finish();
        let mut r = BitReader::new(&raw);
        r.skip_bits(start.into())?;
        kind.decode_rpc(r.sub_reader(call.len() as u64)?)
    }

    #[test]
    fn exact_empty_and_populated_notifications_work_at_each_alignment() {
        for kind in [UpdateHalosEvent, MulticastBeep] {
            for value in [None, Some(4)] {
                let mut w = call(kind, value);
                for start in 0..8 {
                    assert_eq!(read(kind, &w, start), Ok(value));
                    for cut in 0..w.len() {
                        assert!(read(kind, &w[..cut], start).is_err());
                    }
                }
                w.bit(false);
                assert_eq!(read(kind, &w, 0), Err(Error::Framing));
            }
        }
    }

    #[test]
    fn every_unmeasured_code_is_refused() {
        let actions = [
            4, 6, 7, 9, 10, 14, 15, 16, 17, 18, 35, 36, 39, 41, 42, 43, 44, 45, 58, 61, 64, 66, 75,
            80, 81, 83, 85, 86, 87, 88, 96, 97,
        ];
        for (kind, values) in [
            (UpdateHalosEvent, actions.as_slice()),
            (MulticastBeep, &[1, 2, 3, 4]),
        ] {
            for code in 0..1u8 << kind.width() {
                let expected = if values.contains(&code) {
                    Ok(Some(code))
                } else {
                    Err(Error::Value)
                };
                assert_eq!(read(kind, &call(kind, Some(code)), 5), expected);
            }
        }
    }

    #[test]
    fn prefix_handle_width_and_terminator_must_each_be_canonical() {
        for kind in [UpdateHalosEvent, MulticastBeep] {
            let w = call(kind, Some(4));
            for i in (0..17).chain(w.len() - 8..w.len()) {
                let mut bad = w.clone();
                bad[i] = !bad[i];
                assert!(read(kind, &bad, 1).is_err(), "{kind:?} bit {i}");
            }
            for pos in [1, 9, w.len() - 8] {
                let mut bad = w.clone();
                bad[pos] = true;
                bad.splice(pos + 8..pos + 8, [false; 8]);
                assert!(read(kind, &bad, 2).is_err());
            }
        }
        let call = call(UpdateHalosEvent, Some(87));
        assert_eq!(read(UpdateHalosEvent, &call, 3), Ok(Some(87)));
        assert_eq!(read(MulticastBeep, &call, 4), Err(Error::Framing));
    }
}
