#![forbid(unsafe_code)]

//! Complete block preflight for both archive kinds. Build a sequence of
//! disjoint writes before entering the vendor decoder. Consecutive compressed
//! blocks share a single decoder call and therefore share history.
//!
//! Mermaid's stored, equal-length and fill cases follow ValorantReplayParser
//! PR #28. Other decoder tags keep the vendored format's own quantum rules.

use crate::archive::grow_output;
use crate::{ContainerError as Error, ContainerReadError as ReadError};
use std::borrow::Cow;
use std::io::{BufReader, Read};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};

const BLOCK: usize = 1 << 18;
const SMALL: usize = 1 << 14;
const MERMAID: u8 = 10;

type Result<T, E = ReadError> = std::result::Result<T, E>;

fn invalid(message: impl Into<String>) -> Error {
    Error::OodleDecompression(message.into())
}

/// A slice needs no copy. For a nonseekable source retain the coded quanta
/// so preflight and decoding see the same bytes. Raw Mermaid blocks can
/// bypass this storage entirely because they never enter the codec.
struct Input<'a> {
    source: Option<&'a mut dyn Read>,
    bytes: Cow<'a, [u8]>,
    cursor: usize,
    left: usize,
}

impl Input<'_> {
    /// Reserve space only for a checked extent. Return offsets instead of
    /// borrows because growing a streaming snapshot can relocate it.
    fn take(&mut self, n: usize, error: &'static str) -> Result<Range<usize>> {
        self.left = self.left.checked_sub(n).ok_or_else(|| invalid(error))?;
        let start = self.cursor;
        self.cursor += n;
        if let Some(source) = &mut self.source {
            let bytes = self.bytes.to_mut();
            if bytes.capacity() < self.cursor {
                let grow = bytes.capacity().max(4096).min(n + self.left);
                bytes
                    .try_reserve_exact(n.max(grow))
                    .map_err(|_| std::io::Error::from(std::io::ErrorKind::OutOfMemory))?;
            }
            bytes.resize(self.cursor, 0);
            source.read_exact(&mut bytes[start..])?;
        }
        Ok(start..self.cursor)
    }

    fn number<const N: usize>(&mut self, error: &'static str) -> Result<[u8; N]> {
        let range = self.take(N, error)?;
        Ok(self.bytes[range].try_into().unwrap())
    }

    fn stored(&mut self, output: usize, dst: Range<usize>, out: &mut Vec<u8>) -> Result<Action> {
        const SHORT: &str = "incomplete stored Oodle block";
        if let Some(source) = &mut self.source {
            self.left = self
                .left
                .checked_sub(dst.len())
                .ok_or_else(|| invalid(SHORT))?;
            grow_output(out, dst.end, output)?;
            source.read_exact(&mut out[dst])?;
            Ok(Action::Staged)
        } else {
            Ok(Action::Copy(self.take(dst.len(), SHORT)?))
        }
    }
}

#[derive(Debug)]
enum Action {
    /// Encoded block(s), including headers, passed together to the vendor.
    Codec(Range<usize>),
    Copy(Range<usize>),
    Fill(u8),
    /// A stored block was read directly into the destination.
    Staged,
}

#[derive(Debug)]
struct Run {
    write: Range<usize>,
    action: Action,
}

pub(super) fn decode(input: &[u8], output: usize, out: &mut Vec<u8>) -> Result<usize, Error> {
    let mut stream = Input {
        source: None,
        bytes: Cow::Borrowed(input),
        cursor: 0,
        left: input.len(),
    };
    execute(&mut stream, output, out).map_err(|error| match error {
        ReadError::Container(e) => e,
        // The borrowed path never calls Read.
        ReadError::Io(e) => invalid(e.to_string()),
    })
}

pub(super) fn decode_reader(
    reader: &mut impl Read,
    len: usize,
    output: usize,
    out: &mut Vec<u8>,
) -> Result<usize> {
    // Limit before buffering. Even an eager read-ahead cannot cross from
    // the declared codec stream into its outer trailer.
    let mut source = BufReader::new(reader.take(len as u64));
    let mut stream = Input {
        source: Some(&mut source),
        bytes: Cow::Owned(Vec::new()),
        cursor: 0,
        left: len,
    };
    execute(&mut stream, output, out)
}

fn execute(stream: &mut Input<'_>, output: usize, out: &mut Vec<u8>) -> Result<usize> {
    debug_assert!(out.is_empty());
    let runs = preflight(stream, output, out)?;
    grow_output(out, output, output)?;
    for Run { write, action } in runs {
        let dst = &mut out[write];
        match action {
            Action::Codec(range) => decode_run(&stream.bytes[range], dst)?,
            Action::Copy(range) => dst.copy_from_slice(&stream.bytes[range]),
            Action::Fill(value) => dst.fill(value),
            Action::Staged => {}
        }
    }
    Ok(stream.left)
}

fn block_header(stream: &mut Input<'_>) -> Result<(u8, u8)> {
    let bytes @ [flags, method] = stream.number("incomplete Oodle block header")?;
    if flags & 0x3f != 0x0c || !matches!(method & 0x7f, 5 | 6 | MERMAID | 11 | 12) {
        return Err(invalid(format!(
            "invalid block header {:04X}",
            u16::from_le_bytes(bytes)
        ))
        .into());
    }
    Ok((flags, method))
}

fn preflight(stream: &mut Input<'_>, output: usize, out: &mut Vec<u8>) -> Result<Vec<Run>> {
    let blocks = output.div_ceil(BLOCK);
    if stream.left < blocks * 2 {
        return Err(invalid(format!(
            "{} compressed bytes cannot hold {output} decompressed bytes",
            stream.left
        ))
        .into());
    }
    if output == 0 {
        // An old non-Mermaid archive with no output reports the entire
        // codec input as unread. A Mermaid stream must be exactly empty.
        if stream.left != 0 {
            let original = stream.left;
            let (_, method) = block_header(stream)?;
            if method & 0x7f == MERMAID {
                return Err(invalid("unexpected trailing Oodle data").into());
            }
            stream.left = original;
        }
        return Ok(Vec::new());
    }

    let mut runs: Vec<Run> = Vec::new();
    let mut has_mermaid = false;
    let mut reset_required = false;
    for start in (0..output).step_by(BLOCK) {
        let write = start..output.min(start + BLOCK);
        let block_start = stream.cursor;
        let (flags, method) = block_header(stream)?;
        let stored = flags & 0x40 != 0;
        let reset = flags & 0x80 != 0;
        let decoder = method & 0x7f;
        let (action, coded) = if decoder == MERMAID {
            has_mermaid = true;
            if method != MERMAID {
                return Err(invalid("checksummed Mermaid block unsupported").into());
            }
            let kind = if stored {
                Quantum::Stored
            } else {
                large_quantum(stream, write.len())?
            };
            match kind {
                Quantum::Stored => (stream.stored(output, write.clone(), out)?, false),
                Quantum::Fill(byte) => (Action::Fill(byte), false),
                Quantum::Coded => (Action::Codec(block_start..stream.cursor), true),
            }
        } else {
            // Validate every intervening extent so a later Mermaid header
            // cannot be hidden behind a different decoder tag.
            let coded = vendor_block(stream, method, stored, write.len())?;
            (Action::Codec(block_start..stream.cursor), coded)
        };
        // A change of tag cannot restore a dictionary lost to a stored
        // or fill block. Leave purely vendor-managed streams intact.
        let separate = has_mermaid && coded && reset_required;
        if separate && !reset {
            return Err(invalid("Oodle block requires unavailable dictionary history").into());
        }
        reset_required = !coded;
        if let (false, Some(last), Action::Codec(next)) = (separate, runs.last_mut(), &action) {
            if let Action::Codec(range) = &mut last.action {
                range.end = next.end;
                last.write.end = write.end;
                continue;
            }
        }
        runs.push(Run { write, action });
    }
    if has_mermaid && stream.left != 0 {
        return Err(invalid("unexpected trailing Oodle data").into());
    }
    Ok(runs)
}

enum Quantum {
    Coded,
    Stored,
    Fill(u8),
}

fn large_header(stream: &mut Input<'_>) -> Result<usize> {
    let [a, b, c] = stream.number("incomplete Oodle quantum header")?;
    Ok(u32::from_be_bytes([0, a, b, c]) as usize)
}

fn large_quantum(stream: &mut Input<'_>, destination: usize) -> Result<Quantum> {
    let header = large_header(stream)?;
    let len = (header & (BLOCK - 1)) + 1;
    if len == BLOCK {
        if header / BLOCK != 1 {
            return Err(invalid("invalid Oodle fill block").into());
        }
        let [value] = stream.number("incomplete Oodle fill block")?;
        return Ok(Quantum::Fill(value));
    }
    if len > destination {
        return Err(invalid("Oodle quantum exceeds its destination").into());
    }
    if len == destination {
        return Ok(Quantum::Stored);
    }
    stream.take(len, "incomplete compressed Oodle quantum")?;
    Ok(Quantum::Coded)
}

// The remaining vendor formats may encode more bytes than they produce.
// LZNA and Bitknit have up to sixteen independently framed 16 KiB quanta
// per block. Leave model setup and whole-match semantics to the decoder.
// Return whether this block contains any coded data.
fn vendor_block(stream: &mut Input<'_>, method: u8, stored: bool, size: usize) -> Result<bool> {
    if stored {
        stream.take(size, "incomplete stored Oodle block")?;
        return Ok(false);
    }
    let quantum = if matches!(method & 0x7f, 5 | 11) {
        SMALL
    } else {
        BLOCK
    };
    let mut coded = false;
    for at in (0..size).step_by(quantum) {
        let header = if quantum == SMALL {
            usize::from(u16::from_be_bytes(
                stream.number("incomplete Oodle quantum header")?,
            ))
        } else {
            large_header(stream)?
        };
        let len = (header & (quantum - 1)) + 1;
        if len < quantum {
            if method & 0x80 != 0 {
                return Err(invalid("checksummed quantum unsupported").into());
            }
            coded = true;
            stream.take(len, "incomplete compressed Oodle quantum")?;
            continue;
        }
        match (quantum, header / quantum) {
            (_, 1) => {
                stream.take(1, "incomplete Oodle fill block")?;
            }
            (SMALL, 2) => {
                stream.take(SMALL.min(size - at), "incomplete stored Oodle quantum")?;
            }
            (SMALL, 0) => {
                coded = true;
                let word = u16::from_be_bytes(stream.number("incomplete whole-match distance")?);
                if word < 0x8000 {
                    // Each continuation represents at least 128 times the
                    // current scale. Reject a digit that cannot fit usize.
                    let mut shift = 15;
                    loop {
                        let [digit] = stream.number("incomplete whole-match distance")?;
                        if digit >= 128 {
                            break;
                        }
                        shift += 7;
                        if shift >= usize::BITS {
                            return Err(invalid("whole match distance overflow").into());
                        }
                    }
                }
            }
            _ => return Err(invalid(format!("Invalid quantum header {header}")).into()),
        }
    }
    Ok(coded)
}

fn decode_run(input: &[u8], dst: &mut [u8]) -> Result<(), Error> {
    let actual = guarded(|| {
        oozextract::Extractor::new()
            .read_from_slice(input, dst)
            .map_err(|e| invalid(format!("{e:?}")))
    })?;
    check_length(dst.len(), actual)
}

fn check_length(expected: usize, actual: usize) -> Result<(), Error> {
    if actual == expected {
        Ok(())
    } else {
        Err(Error::OodleOutputSizeMismatch { expected, actual })
    }
}

/// Keep the unwind boundary around the codec alone. Errors from the
/// caller's input remain ordinary I/O errors.
fn guarded<T>(decode: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    catch_unwind(AssertUnwindSafe(decode)).unwrap_or_else(|payload| {
        let reason = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("non-string panic payload");
        Err(invalid(format!("decoder panicked: {reason}")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preflight_plans_disjoint_writes_before_any_codec_call() {
        // Deliberately undecodable one-byte coded bodies are enough to
        // inspect the plan without entering the decoder.
        let bytes = [
            0x8c, 10, 0, 0, 0, 1, 0x0c, 10, 0, 0, 0, 2, 0x0c, 10, 7, 255, 255, 4, 0x8c, 10, 0, 0,
            0, 3, 0x4c, 10, 5, 6,
        ];
        let mut input = Input {
            bytes: Cow::Borrowed(&bytes),
            left: bytes.len(),
            source: None,
            cursor: 0,
        };
        let mut out = Vec::new();
        let runs = preflight(&mut input, 4 * BLOCK + 2, &mut out).unwrap();
        assert_eq!(input.left, 0);
        assert!(out.is_empty());
        assert_eq!(runs.len(), 4);
        assert_eq!(runs[0].write, 0..2 * BLOCK);
        assert_eq!(runs[1].write, 2 * BLOCK..3 * BLOCK);
        assert_eq!(runs[2].write, 3 * BLOCK..4 * BLOCK);
        assert_eq!(runs[3].write, 4 * BLOCK..4 * BLOCK + 2);
        assert!(matches!(&runs[0].action, Action::Codec(r) if r == &(0..12)));
        assert!(matches!(runs[1].action, Action::Fill(4)));
        assert!(matches!(&runs[2].action, Action::Codec(r) if r == &(18..24)));
        assert!(matches!(&runs[3].action, Action::Copy(r) if r == &(26..28)));
    }

    #[test]
    fn decoded_size_is_exact() {
        assert_eq!(check_length(7, 7), Ok(()));
        for actual in [0, 6, 8, usize::MAX] {
            assert_eq!(
                check_length(7, actual),
                Err(Error::OodleOutputSizeMismatch {
                    expected: 7,
                    actual
                })
            );
        }
    }

    #[test]
    fn codec_failures_remain_structural() {
        assert_eq!(guarded(|| Ok(42)), Ok(42));
        assert_eq!(guarded::<()>(|| Err(invalid("bad"))), Err(invalid("bad")));
        assert_eq!(
            guarded::<()>(|| panic!("codec")),
            Err(invalid("decoder panicked: codec"))
        );
        assert_eq!(
            guarded::<()>(|| std::panic::panic_any(0u8)),
            Err(invalid("decoder panicked: non-string panic payload"))
        );
    }
}
