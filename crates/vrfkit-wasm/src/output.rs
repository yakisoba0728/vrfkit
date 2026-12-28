//! Count once into a capped sink, then stream the same immutable document
//! to its exact JS allocation. A full JSON buffer never lives in Wasm.

use std::io::{self, BufWriter, ErrorKind, Write};
use vrfkit::vrfview::{Bundle, browser::Failure};

const LIMIT: usize = 32 * 1024 * 1024;
const BUFFER: usize = 64 * 1024;

struct Sink<F> {
    limit: usize,
    used: usize,
    rejected: bool,
    send: F,
}

impl<F: FnMut(u32, &[u8])> Write for Sink<F> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.rejected || bytes.len() > self.limit - self.used {
            self.rejected = true;
            return Err(ErrorKind::FileTooLarge.into());
        }
        (self.send)(self.used as u32, bytes);
        self.used += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn count(bundle: &Bundle) -> Result<u32, Failure> {
    let mut sink = Sink {
        limit: LIMIT,
        used: 0,
        rejected: false,
        send: |_: u32, _: &[u8]| {},
    };
    let result = bundle.write_json(&mut sink);
    if sink.rejected {
        return Err(Failure::OutputLimit);
    }
    result.map_err(|_| Failure::Serialize)?;
    Ok(sink.used as u32)
}

pub(crate) fn write(
    bundle: &Bundle,
    len: u32,
    send: impl FnMut(u32, &[u8]),
) -> Result<(), Failure> {
    let mut sink = Sink {
        limit: len as usize,
        used: 0,
        rejected: false,
        send,
    };
    let mut writer = BufWriter::with_capacity(BUFFER, &mut sink);
    bundle
        .write_json(&mut writer)
        .map_err(|_| Failure::Serialize)?;
    writer.flush().map_err(|_| Failure::Serialize)?;
    drop(writer);
    if sink.rejected || sink.used != sink.limit {
        return Err(Failure::Serialize);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_ceiling_then_one_byte_over_with_sticky_refusal() {
        let mut sink = Sink {
            limit: LIMIT,
            used: 0,
            rejected: false,
            send: |_: u32, _: &[u8]| {},
        };
        let block = [0; BUFFER];
        for _ in 0..LIMIT / BUFFER {
            sink.write_all(&block).unwrap();
        }
        assert_eq!(sink.used, LIMIT);
        assert!(!sink.rejected);
        assert!(sink.write_all(b"X").is_err());
        assert!(sink.write(&[]).is_err());
        assert!(sink.rejected);
        assert_eq!(sink.used, LIMIT);
    }

    #[test]
    fn short_or_long_second_pass_is_a_failure() {
        let data = crate::support::replay(false, true);
        let (bundle, _) = vrfkit::vrfview::Options::default().read(&data).unwrap();
        let expected = serde_json::to_vec(&bundle).unwrap();
        let n = count(&bundle).unwrap();
        assert_eq!(n as usize, expected.len());
        let mut actual = vec![];
        write(&bundle, n, |at, bytes| {
            assert_eq!(at as usize, actual.len());
            actual.extend_from_slice(bytes);
        })
        .unwrap();
        assert_eq!(actual, expected);
        for wrong in [n - 1, n + 1] {
            assert_eq!(write(&bundle, wrong, |_, _| {}), Err(Failure::Serialize));
        }
    }
}
