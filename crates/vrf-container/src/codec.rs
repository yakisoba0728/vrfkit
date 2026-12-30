#![forbid(unsafe_code)]

//! Complete block preflight for both archive kinds. Build a sequence of
//! disjoint writes before entering either decoder. Consecutive compressed
//! blocks share the same checked history.
//!
//! Mermaid's stored, equal-length and fill cases follow ValorantReplayParser
//! PR #28. Other decoder tags keep the vendored format's own quantum rules.

use crate::archive::{grow_output, trim_retained};
use crate::{ContainerError as Error, ContainerReadError as ReadError, MermaidPolicy};
use std::io::{BufReader, Read, Seek};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};

mod direct;
mod seek;

const BLOCK: usize = 1 << 18;
const SMALL: usize = 1 << 14;
const MERMAID: u8 = 10;

type Result<T, E = ReadError> = std::result::Result<T, E>;

fn invalid(message: impl Into<String>) -> Error {
    Error::OodleDecompression(message.into())
}

/// A slice needs no copy. For a nonseekable source retain the coded quanta
/// so preflight and decoding see the same bytes. A terminal raw block
/// cannot seed a later match and can go straight to the output.
struct Input<'a> {
    source: Source<'a>,
    cursor: usize,
    left: usize,
}

enum Source<'a> {
    Slice(&'a [u8]),
    Forward(&'a mut dyn Read, Vec<u8>),
    Indexed(seek::Index<'a>),
}

impl Input<'_> {
    /// Reserve space only for a checked extent. Return offsets instead of
    /// borrows because growing a streaming snapshot can relocate it.
    fn take(&mut self, n: usize, error: &'static str) -> Result<Range<usize>> {
        self.left = self.left.checked_sub(n).ok_or_else(|| invalid(error))?;
        let start = self.cursor;
        self.cursor += n;
        if let Source::Forward(source, bytes) = &mut self.source {
            if bytes.capacity() < self.cursor {
                bytes.truncate(start);
                let grow = bytes.capacity().max(4096).min(n + self.left);
                bytes
                    .try_reserve_exact(n.max(grow))
                    .map_err(|_| std::io::Error::from(std::io::ErrorKind::OutOfMemory))?;
            }
            if self.cursor > bytes.len() {
                bytes.resize(self.cursor, 0);
            }
            source.read_exact(&mut bytes[start..self.cursor])?;
        }
        Ok(start..self.cursor)
    }

    fn number<const N: usize>(&mut self, error: &'static str) -> Result<[u8; N]> {
        let range = self.take(N, error)?;
        let bytes = match &mut self.source {
            Source::Slice(data) => &data[range],
            Source::Forward(_, data) => &data[range],
            Source::Indexed(index) => return Ok(index.capture(range.start, self.left)?),
        };
        Ok(bytes.try_into().unwrap())
    }

    fn stored(
        &mut self,
        output: usize,
        dst: Range<usize>,
        policy: MermaidPolicy,
        out: &mut Vec<u8>,
    ) -> Result<Action> {
        const SHORT: &str = "incomplete stored Oodle block";
        let can_seed = dst.end < output && policy == MermaidPolicy::CheckedHistory;
        // A terminal stored block can share the forward snapshot with the
        // preceding coded run when their aggregate input fits in the output.
        let append = dst.end == output && self.cursor <= dst.start && out.is_empty();
        match &mut self.source {
            Source::Forward(source, _) if !can_seed && !append => {
                self.left = self
                    .left
                    .checked_sub(dst.len())
                    .ok_or_else(|| invalid(SHORT))?;
                grow_output(out, dst.end, output)?;
                source.read_exact(&mut out[dst])?;
                Ok(Action::Staged)
            }
            _ => {
                self.take(dst.len(), SHORT)?;
                Ok(Action::Copy)
            }
        }
    }
}

#[derive(Debug)]
enum Action {
    /// Encoded block(s), including headers, passed together to the vendor.
    Codec,
    Copy,
    Fill(u8),
    /// A stored block was read directly into the destination.
    Staged,
}

#[derive(Debug)]
struct Run {
    encoded: Range<usize>,
    write: Range<usize>,
    action: Action,
    reset: bool,
}

#[derive(Debug, Default)]
struct Plan {
    runs: Vec<Run>,
    // One per output block. Zero excludes a run from the direct decoder,
    // including runs with stored or fill blocks folded in as history.
    mermaid_sizes: Vec<usize>,
}

pub(super) fn decode(
    input: &[u8],
    output: usize,
    policy: MermaidPolicy,
    out: &mut Vec<u8>,
) -> Result<usize, Error> {
    let mut stream = Input {
        source: Source::Slice(input),
        cursor: 0,
        left: input.len(),
    };
    execute(&mut stream, output, policy, out).map_err(|error| match error {
        ReadError::Container(e) => e,
        // The borrowed path never calls Read.
        ReadError::Io(e) => invalid(e.to_string()),
    })
}

pub(super) fn decode_reader(
    reader: &mut impl Read,
    len: usize,
    output: usize,
    policy: MermaidPolicy,
    out: &mut Vec<u8>,
) -> Result<usize> {
    // Limit before buffering. Even an eager read-ahead cannot cross from
    // the declared codec stream into its outer trailer.
    let mut source = BufReader::new(reader.take(len as u64));
    // Retain the caller's allocation for compressed streams that can
    // fit their snapshot in the planned output. Only the bytes just read
    // are exposed to the preflight and the decoder.
    let bytes = if len <= output {
        trim_retained(out);
        std::mem::take(out)
    } else {
        Vec::new()
    };
    let mut stream = Input {
        source: Source::Forward(&mut source, bytes),
        cursor: 0,
        left: len,
    };
    execute(&mut stream, output, policy, out)
}

pub(super) fn decode_seek(
    reader: &mut (impl Read + Seek),
    base: u64,
    len: usize,
    output: usize,
    policy: MermaidPolicy,
    out: &mut Vec<u8>,
) -> Result<usize> {
    let mut stream = Input {
        source: Source::Indexed(seek::Index::new(reader, base)),
        cursor: 0,
        left: len,
    };
    execute(&mut stream, output, policy, out)
}

fn execute(
    stream: &mut Input<'_>,
    output: usize,
    policy: MermaidPolicy,
    out: &mut Vec<u8>,
) -> Result<usize> {
    trim_retained(out);
    let plan = preflight(stream, output, policy, out)?;
    if let Source::Forward(_, bytes) = &mut stream.source {
        if stream.cursor <= output && decode_in_place(bytes, &plan, stream.cursor, output)? {
            *out = std::mem::take(bytes);
            return Ok(stream.left);
        }
    }
    grow_output(out, output, output)?;
    // Keep most of the allocation for the next large archive. When a
    // seekable stream alternates with much smaller bodies, give back one
    // block before decoding them, at most an eighth of the capacity.
    let capacity = out.capacity();
    if matches!(stream.source, Source::Indexed(_))
        && output != 0
        && capacity >= 8 * BLOCK
        && output <= capacity / 2
    {
        out.shrink_to(capacity - BLOCK);
    }
    let mut scratch = Vec::new();
    for run in plan.runs {
        let dst = &mut out[run.write.clone()];
        if matches!(run.action, Action::Codec) {
            let sizes = &plan.mermaid_sizes[run.write.start / BLOCK..run.write.end.div_ceil(BLOCK)];
            if !sizes.contains(&0)
                && direct_run(
                    &mut stream.source,
                    run.encoded.start,
                    sizes,
                    dst,
                    &mut scratch,
                )?
            {
                continue;
            }
            // Overlapping vendor matches can sample a word before writing
            // all of it. Neither a previous archive nor a partial direct
            // decode may supply any of those bytes.
            dst.fill(0);
        }
        let src = match &mut stream.source {
            Source::Slice(bytes) => &bytes[run.encoded],
            Source::Forward(_, bytes) => &bytes[run.encoded],
            Source::Indexed(index) => {
                index.execute(run.encoded, run.action, dst)?;
                continue;
            }
        };
        match run.action {
            Action::Codec => decode_run(src, dst)?,
            Action::Copy => dst.copy_from_slice(&src[src.len() - dst.len()..]),
            Action::Fill(value) => dst.fill(value),
            Action::Staged => {}
        }
    }
    Ok(stream.left)
}

// A forward-only source must keep every checked byte until we know whether
// the complete run is supported. The mode-1 walk over unit slices proves this
// without touching the staged bytes. Keep the input at the high end of the
// allocation so each decoded prefix ends before its unread quantum.
fn decode_in_place(
    bytes: &mut Vec<u8>,
    plan: &Plan,
    encoded: usize,
    output: usize,
) -> Result<bool> {
    let (run, tail) = match plan.runs.as_slice() {
        [run] => (run, 0),
        [run, last] if matches!(last.action, Action::Copy) => (run, last.write.len()),
        _ => return Ok(false),
    };
    let sizes = &plan.mermaid_sizes[..run.write.end.div_ceil(BLOCK)];
    if sizes.contains(&0) {
        return Ok(false);
    }
    // Put each body at space - (encoded - at). It must start at or
    // after the end of the corresponding decoded block.
    let mut at = 0;
    let mut space = output;
    for (i, &size) in sizes.iter().enumerate() {
        at += 5;
        let end = output.min((i + 1) * BLOCK);
        if !direct::check(&bytes[at..at + size], end, i * BLOCK) {
            return Ok(false);
        }
        space = space.max(end + (encoded - at));
        at += size;
    }
    if space > crate::MAX_CHUNK_SIZE as usize {
        return Ok(false);
    }
    debug_assert_eq!(at, run.encoded.end);
    grow_output(bytes, space, space)?;
    at = space - encoded;
    bytes.copy_within(..encoded, at);
    for (i, &size) in sizes.iter().enumerate() {
        at += 5;
        let end = output.min((i + 1) * BLOCK);
        let (dst, src) = bytes.split_at_mut(at);
        direct::quantum(&src[..size], &mut dst[..end], i * BLOCK)
            .ok_or_else(|| invalid("inconsistent Mermaid output plan"))?;
        at += size;
    }
    if tail != 0 {
        bytes.copy_within(space - tail..space, output - tail);
    }
    bytes.truncate(output);
    Ok(true)
}

// A plain Mermaid run borrows both byte streams from the current quantum.
// Only a seekable input needs a buffer. Grow it to the largest encoded
// quantum in this run, then reuse it for all following runs.
fn direct_run(
    source: &mut Source<'_>,
    mut at: usize,
    sizes: &[usize],
    dst: &mut [u8],
    scratch: &mut Vec<u8>,
) -> Result<bool> {
    if matches!(source, Source::Indexed(_)) {
        let max = sizes.iter().copied().max().unwrap_or_default();
        if max > scratch.len() {
            scratch
                .try_reserve_exact(max - scratch.len())
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::OutOfMemory))?;
            scratch.resize(max, 0);
        }
    }
    for (i, &size) in sizes.iter().enumerate() {
        at += 5; // checked block and quantum headers
        let bytes = match source {
            Source::Slice(data) => &data[at..at + size],
            Source::Forward(_, data) => &data[at..at + size],
            Source::Indexed(index) => {
                index.read_at(at, &mut scratch[..size])?;
                &scratch[..size]
            }
        };
        let end = dst.len().min((i + 1) * BLOCK);
        if direct::quantum(bytes, &mut dst[..end], i * BLOCK).is_none() {
            // An unsupported or invalid inner format belongs to the complete
            // decoder, including its error diagnostics. Restart cleanly.
            return Ok(false);
        }
        at += size;
    }
    Ok(true)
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

fn preflight(
    stream: &mut Input<'_>,
    output: usize,
    policy: MermaidPolicy,
    out: &mut Vec<u8>,
) -> Result<Plan> {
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
        return Ok(Plan::default());
    }

    let mut runs: Vec<Run> = Vec::new();
    let mut mermaid_sizes = Vec::with_capacity(blocks);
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
                Quantum::Stored => (stream.stored(output, write.clone(), policy, out)?, false),
                Quantum::Fill(byte) => (Action::Fill(byte), false),
                Quantum::Coded => (Action::Codec, true),
            }
        } else {
            // Validate every intervening extent so a later Mermaid header
            // cannot be hidden behind a different decoder tag.
            let coded = vendor_block(stream, method, stored, write.len())?;
            (Action::Codec, coded)
        };
        mermaid_sizes.push(if decoder == MERMAID && coded {
            stream.cursor - block_start - 5
        } else {
            0
        });
        let mut run = Run {
            encoded: block_start..stream.cursor,
            write,
            action,
            reset,
        };
        let resume = has_mermaid && coded && reset_required;
        reset_required = !coded;
        if resume {
            if !reset {
                if policy == MermaidPolicy::StrictReset {
                    return Err(
                        invalid("Oodle block requires unavailable dictionary history").into(),
                    );
                }
                include_history(&mut runs, &mut run);
            }
        } else if let (Action::Codec, Some(last)) = (&run.action, runs.last_mut()) {
            if matches!(last.action, Action::Codec) {
                last.encoded.end = run.encoded.end;
                last.write.end = run.write.end;
                continue;
            }
        }
        runs.push(run);
    }
    if has_mermaid && stream.left != 0 {
        return Err(invalid("unexpected trailing Oodle data").into());
    }
    Ok(Plan {
        runs,
        mermaid_sizes,
    })
}

/// A match may refer to an earlier checked block when there is no reset.
/// Seed a fresh extractor with that exact encoded prefix, including any
/// preceding compressed run. The extractor writes each seed into its own
/// original block extent. No bytes from another archive or unchecked tail
/// can become dictionary state. Each run is removed at most once.
fn include_history(runs: &mut Vec<Run>, next: &mut Run) {
    while let Some(seed) = runs.pop() {
        debug_assert!(!matches!(seed.action, Action::Staged));
        debug_assert_eq!(seed.write.end, next.write.start);
        debug_assert_eq!(seed.encoded.end, next.encoded.start);
        next.write.start = seed.write.start;
        next.encoded.start = seed.encoded.start;
        next.reset = seed.reset;
        if matches!(seed.action, Action::Codec) || seed.reset {
            break;
        }
    }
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
                    // Track the remaining range in units of the current
                    // digit. A final digit can fit at its shift but overflow
                    // when added to the distance already encoded.
                    let mut room = (usize::MAX - 0x8001 - usize::from(word)) >> 15;
                    loop {
                        let [digit] = stream.number("incomplete whole-match distance")?;
                        room = room
                            .checked_sub(usize::from(digit ^ 0x80))
                            .ok_or_else(|| invalid("whole match distance overflow"))?;
                        if digit >= 128 {
                            break;
                        }
                        room >>= 7;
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
            source: Source::Slice(&bytes),
            left: bytes.len(),
            cursor: 0,
        };
        let mut out = Vec::new();
        let plan = preflight(
            &mut input,
            4 * BLOCK + 2,
            MermaidPolicy::CheckedHistory,
            &mut out,
        )
        .unwrap();
        let runs = plan.runs;
        assert_eq!(plan.mermaid_sizes, [1, 1, 0, 1, 0]);
        assert_eq!(input.left, 0);
        assert!(out.is_empty());
        assert_eq!(runs.len(), 4);
        assert_eq!(runs[0].write, 0..2 * BLOCK);
        assert_eq!(runs[1].write, 2 * BLOCK..3 * BLOCK);
        assert_eq!(runs[2].write, 3 * BLOCK..4 * BLOCK);
        assert_eq!(runs[3].write, 4 * BLOCK..4 * BLOCK + 2);
        assert!(matches!(runs[0].action, Action::Codec));
        assert_eq!(runs[0].encoded, 0..12);
        assert!(matches!(runs[1].action, Action::Fill(4)));
        assert!(matches!(runs[2].action, Action::Codec));
        assert_eq!(runs[2].encoded, 18..24);
        assert!(matches!(runs[3].action, Action::Copy));
        assert_eq!(runs[3].encoded, 24..28);
    }

    #[test]
    fn checked_history_seeds_only_the_verified_prefix_after_a_reset() {
        let bytes = [
            0x8c, 10, 0, 0, 0, 1, // earlier compressed block
            0x8c, 10, 7, 255, 255, 2, // reset with fill
            0x0c, 10, 7, 255, 255, 3, // another fill
            0x0c, 10, 0, 0, 0, 4, // no reset
        ];
        let plan = |policy| {
            let mut input = Input {
                source: Source::Slice(&bytes),
                left: bytes.len(),
                cursor: 0,
            };
            preflight(&mut input, 3 * BLOCK + 4, policy, &mut Vec::new())
        };
        let runs = plan(MermaidPolicy::CheckedHistory).unwrap().runs;
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].write, 0..BLOCK);
        assert_eq!(runs[1].write, BLOCK..3 * BLOCK + 4);
        assert_eq!(runs[1].encoded, 6..24);
        assert!(matches!(runs[1].action, Action::Codec));
        let error = plan(MermaidPolicy::StrictReset).unwrap_err();
        assert!(error.to_string().contains("dictionary"));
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
