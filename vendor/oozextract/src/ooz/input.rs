use crate::ooz::error::{Res, ResultBuilder};
use std::io::Read;

/// Header and raw block reads go directly to the caller's buffer.
/// A compressed quantum must also be addressable as one byte slice.
pub(super) trait Input {
    fn read_to(&mut self, dst: &mut [u8]) -> Res<()>;
    fn read_slice(&mut self, len: usize) -> Res<&[u8]>;
}

pub(super) struct Reader<'a, R> {
    source: &'a mut R,
    buffer: Vec<u8>,
}

impl<'a, R> Reader<'a, R> {
    pub(super) fn new(source: &'a mut R) -> Self {
        Self {
            source,
            buffer: Vec::new(),
        }
    }
}

impl<R: Read> Input for Reader<'_, R> {
    fn read_to(&mut self, dst: &mut [u8]) -> Res<()> {
        Ok(self.source.read_exact(dst)?)
    }

    fn read_slice(&mut self, len: usize) -> Res<&[u8]> {
        if self.buffer.len() < len {
            self.buffer.resize(len.next_power_of_two(), 0);
        }
        let bytes = &mut self.buffer[..len];
        self.source.read_exact(bytes)?;
        Ok(bytes)
    }
}

impl Input for &[u8] {
    fn read_to(&mut self, dst: &mut [u8]) -> Res<()> {
        dst.copy_from_slice(self.read_slice(dst.len())?);
        Ok(())
    }

    fn read_slice(&mut self, len: usize) -> Res<&[u8]> {
        let (bytes, tail) = self.split_at_checked(len).msg_of(&(len, self.len()))?;
        *self = tail;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borrowed_slices_advance_only_on_success() {
        let mut bytes = b"abcd".as_slice();
        assert_eq!(bytes.read_slice(2).unwrap(), b"ab");
        assert!(bytes.read_slice(3).is_err());
        assert_eq!(bytes.read_slice(2).unwrap(), b"cd");
        assert_eq!(bytes.read_slice(0).unwrap(), b"");
    }

    #[test]
    fn the_reader_reuses_one_quantum_buffer() {
        let bytes = b"abcdefghijklmnopqrstuvwxyz";
        let mut input = bytes.as_slice();
        let mut reader = Reader::new(&mut input);
        let mut header = [0; 2];
        reader.read_to(&mut header).unwrap();
        assert_eq!(&header, b"ab");
        assert!(reader.buffer.is_empty());
        assert_eq!(reader.read_slice(8).unwrap(), b"cdefghij");
        let capacity = reader.buffer.capacity();
        assert_eq!(reader.read_slice(2).unwrap(), b"kl");
        assert_eq!(reader.read_slice(7).unwrap(), b"mnopqrs");
        assert_eq!(reader.buffer.capacity(), capacity);
        assert!(reader.read_slice(8).is_err());
    }
}
