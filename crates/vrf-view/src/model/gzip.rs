#![forbid(unsafe_code)]

//! Keep compression, I/O and the caller's writer on the calling thread.
//! Long documents can serialize one block ahead without buffering all JSON.

use super::Bundle;
use flate2::{Compression, GzBuilder};
use std::{
    io::{self, BufWriter, Write},
    sync::mpsc::{SyncSender, sync_channel},
    thread,
};

const BLOCK: usize = 64 << 10;

impl Bundle {
    /// Write one deterministic gzip member, including a single LF inside
    /// the member. Return any failure writing the data, trailer or final flush.
    pub fn write_gzip(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let mut stream = GzBuilder::new()
            .operating_system(255)
            .mtime(0)
            .write(out, Compression::new(5));

        // Even at the shortest decimal widths, this many samples fill
        // multiple blocks. Keep small clips and single-core jobs serial.
        if self.sample_count() >= 8192 && thread::available_parallelism().is_ok_and(|n| n.get() > 1)
        {
            self.pipeline(&mut stream)?;
        } else {
            self.line(&mut stream)?;
        }
        stream.finish()?.flush()
    }

    // Identical buffer boundaries in both paths are important for stable
    // compressed bytes. Only finish the gzip stream after the LF is written.
    fn line(&self, sink: &mut dyn Write) -> io::Result<()> {
        let mut buffer = BufWriter::with_capacity(BLOCK, sink);
        self.write_json(&mut buffer)?;
        buffer.write_all(b"\n")?;
        buffer.into_inner().map_err(|e| e.into_error())?;
        Ok(())
    }

    fn pipeline(&self, stream: &mut dyn Write) -> io::Result<()> {
        thread::scope(|scope| {
            let (send, receive) = sync_channel(1);
            let worker = thread::Builder::new().name("vrf-json".into());
            let Ok(producer) = worker.spawn_scoped(scope, move || self.line(&mut Blocks(send)))
            else {
                return self.line(stream);
            };
            let result = receive
                .iter()
                .try_for_each(|block| stream.write_all(&block));
            // On failure a full queue may be blocking the producer. Wake
            // it before joining and preserve the original writer error.
            drop(receive);
            match producer.join() {
                Ok(encoded) => result.and(encoded),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        })
    }
}

struct Blocks(SyncSender<Vec<u8>>);

impl Write for Blocks {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = data.len().min(BLOCK);
        if n != 0 {
            self.0
                .send(data[..n].to_vec())
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
