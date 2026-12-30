#![forbid(unsafe_code)]

//! One producer can encode ahead while the calling thread owns the writer.
//! Only one block waits in the queue. Neither recycling nor stopping after
//! a write error should ever block the calling thread.

use std::{
    io::{self, Write},
    sync::mpsc::{Receiver, SyncSender, sync_channel},
    thread,
};

pub(super) struct Producer {
    send: SyncSender<Vec<u8>>,
    returned: Receiver<Vec<u8>>,
}

impl Producer {
    pub fn send(&self, bytes: &mut Vec<u8>) -> io::Result<()> {
        let capacity = bytes.capacity();
        self.send
            .send(std::mem::take(bytes))
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        *bytes = self
            .returned
            .try_recv()
            .unwrap_or_else(|_| Vec::with_capacity(capacity));
        Ok(())
    }
}

pub(super) struct Consumer {
    receive: Receiver<Vec<u8>>,
    recycle: SyncSender<Vec<u8>>,
}

impl Consumer {
    pub fn write_next(&self, out: &mut (impl Write + ?Sized)) -> io::Result<bool> {
        let Ok(mut block) = self.receive.recv() else {
            return Ok(false);
        };
        out.write_all(&block)?;
        block.clear();
        // The producer may have finished, or be waiting on a full queue.
        let _ = self.recycle.try_send(block);
        Ok(true)
    }
}

/// If a thread cannot start, the caller receives None and encodes serially.
pub(super) fn run<E: Send>(
    name: &str,
    encode: impl FnOnce(Producer) -> Result<(), E> + Send,
    write: impl FnOnce(Option<Consumer>) -> Result<(), E>,
) -> Result<(), E> {
    thread::scope(|scope| {
        let (send, receive) = sync_channel(1);
        let (recycle, returned) = sync_channel(2);
        let worker = thread::Builder::new().name(name.into());
        let Ok(producer) = worker.spawn_scoped(scope, move || encode(Producer { send, returned }))
        else {
            return write(None);
        };
        // Passing ownership drops the receiver before joining, even on
        // error. Wake a blocked sender and preserve the caller's I/O error.
        let result = write(Some(Consumer { receive, recycle }));
        match producer.join() {
            Ok(encoded) => result.and(encoded),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

#[cfg(any(test, feature = "gzip"))]
const BLOCK: usize = 64 << 10;

pub(super) enum Target<'a> {
    Direct(&'a mut dyn Write),
    #[cfg(feature = "gzip")]
    Queue(Producer),
}

// Use one concrete serde sink for both native formats. Pass a complete
// buffer to the writer or transfer its allocation to the compressor.
pub(super) struct Blocks<'a> {
    bytes: Vec<u8>,
    target: Target<'a>,
    limit: usize,
}

impl<'a> Blocks<'a> {
    pub fn plain(out: &'a mut dyn Write, samples: u64) -> Self {
        // Batch the small metadata writes and pass large sample chunks
        // straight through to the caller.
        let limit = 8192;
        Self {
            bytes: Vec::with_capacity(if samples < 128 { 2048 } else { limit }),
            target: Target::Direct(out),
            limit,
        }
    }

    #[cfg(feature = "gzip")]
    pub fn gzip(target: Target<'a>, samples: u64) -> Self {
        // The logical boundary is fixed for deterministic gzip. Grow into
        // that space on demand for short, mostly metadata-only documents.
        let capacity = match samples {
            0..=127 => 2048,
            128..=1023 => 8192,
            _ => BLOCK,
        };
        Self {
            bytes: Vec::with_capacity(capacity),
            target,
            limit: BLOCK,
        }
    }

    // Keep infrequent flushes and oversized chunks out of the path that
    // appends a single number or delimiter.
    #[inline(never)]
    fn write_block(&mut self, data: &[u8]) -> io::Result<()> {
        self.flush()?;
        if data.len() >= self.limit {
            match &mut self.target {
                Target::Direct(stream) => return stream.write_all(data),
                #[cfg(feature = "gzip")]
                Target::Queue(_) => {
                    for part in data.chunks(self.limit) {
                        self.bytes.extend_from_slice(part);
                        self.flush()?;
                    }
                }
            }
        } else {
            self.bytes.extend_from_slice(data);
        }
        Ok(())
    }
}

impl Write for Blocks<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.write_all(data)?;
        Ok(data.len())
    }

    #[inline]
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        if data.len() < self.limit && data.len() <= self.limit - self.bytes.len() {
            self.bytes.extend_from_slice(data);
            Ok(())
        } else {
            self.write_block(data)
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.bytes.is_empty() {
            return Ok(());
        }
        match &mut self.target {
            Target::Direct(stream) => {
                stream.write_all(&self.bytes)?;
                self.bytes.clear();
            }
            #[cfg(feature = "gzip")]
            Target::Queue(send) => send.send(&mut self.bytes)?,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Writes(Vec<usize>);

    impl Write for Writes {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.push(bytes.len());
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            panic!("do not force a sync flush on the compressor")
        }
    }

    #[test]
    fn small_initial_buffer_preserves_original_token_boundaries() {
        let bytes = vec![0; BLOCK + 3];
        let mut expected = io::BufWriter::with_capacity(BLOCK, Writes::default());
        let mut output = Writes::default();
        let mut buffer = Blocks {
            bytes: Vec::with_capacity(8192),
            target: Target::Direct(&mut output),
            limit: BLOCK,
        };
        for size in [1, 8192, BLOCK - 8194, 2, BLOCK - 2, BLOCK, 5, BLOCK + 3, 1] {
            expected.write_all(&bytes[..size]).unwrap();
            buffer.write_all(&bytes[..size]).unwrap();
        }
        buffer.flush().unwrap();
        let reference = expected.into_inner().map_err(|e| e.into_error()).unwrap();
        assert_eq!(output.0, reference.0);
    }
}
