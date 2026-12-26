mod bitknit;
mod kraken;
mod leviathan;
mod lz;
mod lzna;
mod mermaid;

use crate::decoder::Core;
use crate::decoder::pointer::{Pointer, PointerDest};
use crate::ooz::error::{Res, ResultBuilder};
use std::fmt::Debug;

pub(crate) use bitknit::*;
pub(crate) use kraken::Kraken;
pub(crate) use leviathan::Leviathan;
pub(crate) use lzna::*;
pub(crate) use mermaid::Mermaid;

pub trait Algorithm: Debug {
    fn process(
        &self,
        core: &mut Core,
        mode: usize,
        src: Pointer<{ PointerDest::INPUT }>,
        src_used: usize,
        dst_start: Pointer<{ PointerDest::OUTPUT }>,
        dst: Pointer<{ PointerDest::OUTPUT }>,
        dst_size: usize,
    ) -> Res<()>;
}

/// Small-block matches repeat a byte sequence. Copy one period from
/// the history, then double the initialized run until the request is
/// filled. The destination's initial contents are never read.
pub(crate) fn repeat_match(out: &mut [u8], dst: usize, distance: usize, len: usize) -> Res<()> {
    let start = dst
        .checked_sub(distance)
        .filter(|_| distance != 0)
        .msg_of(&"invalid match distance")?;
    let (prefix, tail) = out.split_at_mut_checked(dst).msg_of(&"match start")?;
    let run = tail.get_mut(..len).msg_of(&"match length")?;
    let mut done = distance.min(len);
    run[..done].copy_from_slice(&prefix[start..start + done]);
    while done < len {
        let count = done.min(len - done);
        run.copy_within(..count, done);
        done += count;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
