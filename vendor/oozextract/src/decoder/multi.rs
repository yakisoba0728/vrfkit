//! Multi-array entropy blocks. Some store each output independently.
//! Others store a set of input lanes and a list of intervals to interleave.

use super::pointer::{Pointer, Stream, take};
use super::{BitReader, Core};
use crate::ooz::error::{ErrorContext, Res, ResultBuilder};
use std::ops::Range;

type Window<const DEST: u8> = Range<Pointer<DEST>>;

impl Core<'_> {
    /// Return (input consumed, total output) and each array's output window.
    pub(crate) fn decode_multi_array<const SRC: u8, const DST: u8, const TMP: u8>(
        &mut self,
        mut src: Window<SRC>,
        dst: Window<DST>,
        arrays: &mut [Stream<DST>],
        scratch: Pointer<TMP>,
    ) -> Res<(usize, usize)> {
        let start = src.start;
        self.assert_le(start, src.end)?;
        self.assert_le(4, src.end - start)?;
        self.assert_le(dst.start, dst.end)?;
        self.assert_ne(arrays.len(), 0)?;
        let capacity = dst.end - dst.start;
        let marker = self.get_byte(start)?;
        self.assert_ne(marker & 0x80, 0)?;
        src.start += 1;
        let count = usize::from(marker & 0x3f);
        let size = if count == 0 {
            self.lanes(&mut src, dst.start, capacity, arrays, |_| scratch)?
        } else {
            let mut storage = [(scratch, 0); 63];
            let lanes = &mut storage[..count];
            // Every lane must be exhausted, so their total cannot exceed
            // the destination. Reserve earlier lanes while reading later ones.
            let size = self.lanes(&mut src, scratch, capacity, lanes, |next| next)?;
            self.interleave(&mut src, dst.start, arrays, lanes, scratch + size, size)?;
            size
        };
        Ok((src.start - start, size))
    }

    fn lanes<const SRC: u8, const DST: u8, const TMP: u8>(
        &mut self,
        src: &mut Window<SRC>,
        dst: Pointer<DST>,
        capacity: usize,
        arrays: &mut [Stream<DST>],
        work: impl Fn(Pointer<DST>) -> Pointer<TMP>,
    ) -> Res<usize> {
        let mut total = 0;
        for (ptr, len) in arrays {
            *ptr = dst + total;
            src.start += self.decode_bytes(
                ptr,
                src.start,
                src.end,
                len,
                capacity - total,
                true,
                work(*ptr),
            )?;
            total += *len;
        }
        Ok(total)
    }

    /// Read a table into scratch. Nested blocks use space beyond this
    /// table, as for the entropy lanes above.
    fn interval_table<const SRC: u8, const TMP: u8>(
        &mut self,
        src: &mut Window<SRC>,
        start: Pointer<TMP>,
        limit: usize,
    ) -> Res<Stream<TMP>> {
        let mut length = 0;
        let mut ptr = start;
        src.start += self.decode_bytes(
            &mut ptr,
            src.start,
            src.end,
            &mut length,
            limit,
            true,
            start,
        )?;
        Ok((ptr, length))
    }

    fn interleave<const SRC: u8, const DST: u8, const TMP: u8>(
        &mut self,
        src: &mut Window<SRC>,
        mut dst: Pointer<DST>,
        arrays: &mut [Stream<DST>],
        lanes: &mut [Stream<TMP>],
        scratch: Pointer<TMP>,
        total: usize,
    ) -> Res<()> {
        self.assert_le(2, src.end - src.start)?;
        let flags = self.get_le_bytes(src.start, 2)?;
        src.start += 2;
        let mut indexes = self.interval_table(src, scratch, total)?;
        self.assert_le(arrays.len(), indexes.1)?;
        // In the packed form every index, including each end marker, has a
        // length in its high nibble. The separate table omits end markers.
        let mut widths = if flags & 0x8000 == 0 {
            let count = indexes.1 - arrays.len();
            let table = self.interval_table(src, scratch + indexes.1, count)?;
            self.assert_eq(table.1, count)?;
            Some(table)
        } else {
            None
        };

        let bytes = flags & 0x3fff;
        self.assert_le(bytes, src.end - src.start)?;
        let end = src.start + bytes;
        let mut front = BitReader::<SRC>::new(self, src.start, end)?;
        let mut back = BitReader::<SRC, true>::new(self, src.start, end)?;
        let mut forward = true;
        for array in arrays {
            let start = dst;
            loop {
                let key = self.get_byte(take(&mut indexes, 1)?)?;
                let (source, width) = match &mut widths {
                    Some(_) if key == 0 => break,
                    Some(table) => (key, self.get_byte(take(table, 1)?)?),
                    None => (key & 15, key >> 4),
                };
                let len = if forward {
                    front.interval_length(self, width)?
                } else {
                    back.interval_length(self, width)?
                };
                forward = !forward;
                if source == 0 {
                    break;
                }
                let lane = lanes
                    .get_mut(usize::from(source - 1))
                    .msg_of(&"invalid interval source")?;
                self.copy_bytes(dst, take(lane, len)?, len)?;
                dst += len;
            }
            *array = (start, dst - start);
        }
        self.assert_eq(indexes.1, 0)?;
        self.assert_eq(front.position(), back.position())?;
        for &(_, remaining) in lanes.iter() {
            self.assert_eq(remaining, 0)?;
        }
        src.start = end;
        Ok(())
    }
}
