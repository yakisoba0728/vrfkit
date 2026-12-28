//! One reusable input window. A miss must fill exactly the requested range.

use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use vrfkit::vrfview::browser::{Failure, MAX_INPUT_BYTES};

pub(crate) const WINDOW: usize = 256 * 1024;

pub(crate) struct Window<F> {
    fetch: F,
    total: u32,
    pos: u32,
    start: u32,
    valid: usize,
    bytes: Vec<u8>,
}

impl<F> Window<F> {
    pub(crate) fn new(size: f64, fetch: F) -> Result<Self, Failure> {
        if !(1.0..=f64::from(MAX_INPUT_BYTES)).contains(&size) || size.fract() != 0. {
            return Err(Failure::InputSize);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(WINDOW)
            .map_err(|_| Failure::Budget)?;
        bytes.resize(WINDOW, 0);
        Ok(Self {
            fetch,
            total: size as u32,
            pos: 0,
            start: 0,
            valid: 0,
            bytes,
        })
    }
}

impl<F: FnMut(u32, &mut [u8]) -> io::Result<()>> Read for Window<F> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if dst.is_empty() || self.pos == self.total {
            return Ok(0);
        }
        if self.pos < self.start || (self.pos - self.start) as usize >= self.valid {
            self.start = self.pos;
            self.valid = 0;
            let want = WINDOW.min((self.total - self.pos) as usize);
            (self.fetch)(self.start, &mut self.bytes[..want])?;
            self.valid = want;
        }
        let at = (self.pos - self.start) as usize;
        let n = dst.len().min(self.valid - at);
        dst[..n].copy_from_slice(&self.bytes[at..at + n]);
        self.pos += n as u32;
        Ok(n)
    }
}

impl<F> Seek for Window<F> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let total = u64::from(self.total);
        let target = match pos {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => u64::from(self.pos).checked_add_signed(n),
            SeekFrom::End(n) => total.checked_add_signed(n),
        }
        .filter(|&n| n <= total)
        .ok_or(ErrorKind::InvalidInput)?;
        if pos == SeekFrom::End(0) {
            // Extent probes separate traversals, even for a one-window Blob.
            self.valid = 0;
        }
        self.pos = target as u32;
        Ok(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_checked_before_coercion_or_callback() {
        let max = f64::from(MAX_INPUT_BYTES);
        for n in [0., -1., 0.25, 1.5, f64::NAN, f64::INFINITY, max + 1.] {
            assert!(matches!(Window::new(n, ()), Err(Failure::InputSize)));
        }
        for n in [1., 48. * 1024. * 1024., max] {
            assert!(Window::new(n, ()).is_ok());
        }
    }

    #[test]
    fn seeks_skip_bytes_and_reuse_the_current_window() {
        let mut reads = vec![];
        let len = WINDOW * 3 + 7;
        let mut input = Window::new(len as f64, |offset: u32, buf: &mut [u8]| {
            reads.push((offset, buf.len()));
            for (i, b) in buf.iter_mut().enumerate() {
                *b = (offset as usize + i) as u8;
            }
            Ok(())
        })
        .unwrap();
        let mut dst = [0; 8];
        assert_eq!(input.read(&mut []).unwrap(), 0);
        input.read_exact(&mut dst).unwrap();
        assert_eq!(dst, [0, 1, 2, 3, 4, 5, 6, 7]);
        input.seek(SeekFrom::Current(-4)).unwrap();
        input.read_exact(&mut dst).unwrap();
        assert_eq!(dst[0], 4);
        input.seek(SeekFrom::Start(WINDOW as u64 - 2)).unwrap();
        assert_eq!(input.read(&mut dst).unwrap(), 2);
        assert_eq!(&dst[..2], &[254, 255]);
        input.seek(SeekFrom::End(-7)).unwrap();
        for bad in [
            SeekFrom::Current(i64::MIN),
            SeekFrom::End(1),
            SeekFrom::Start(u64::MAX),
        ] {
            assert!(input.seek(bad).is_err());
        }
        assert_eq!(input.read(&mut dst).unwrap(), 7);
        assert_eq!(input.read(&mut dst).unwrap(), 0);
        assert_eq!(reads, [(0, WINDOW), (3 * WINDOW as u32, 7)]);
    }

    #[test]
    fn failed_refills_invalidate_old_bytes() {
        let mut input = Window::new((WINDOW + 10) as f64, |at: u32, dst: &mut [u8]| {
            if at > 0 {
                return Err(io::Error::from(ErrorKind::Other));
            }
            dst.fill(19);
            Ok(())
        })
        .unwrap();
        input.read_exact(&mut [0]).unwrap();
        input.seek(SeekFrom::Start(WINDOW as u64)).unwrap();
        for _ in 0..2 {
            assert!(input.read(&mut [0]).is_err());
        }
        input.rewind().unwrap();
        let mut one = [0];
        input.read_exact(&mut one).unwrap();
        assert_eq!(one, [19]);
    }
}
