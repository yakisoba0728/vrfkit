#![forbid(unsafe_code)]

//! Keep compression, I/O and the caller's writer on the calling thread.
//! Long documents can serialize one block ahead without buffering all JSON.

use super::{
    Bundle,
    pipeline::{self, Blocks, Target},
};
use flate2::{Compression, GzBuilder};
use std::{
    io::{self, Write},
    thread,
};

impl Bundle {
    /// Write one deterministic gzip member, including a single LF inside
    /// the member. Return any failure writing the data, trailer or final flush.
    pub fn write_gzip(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let mut writer = out;
        self.native_gzip(&mut writer)
    }

    #[inline(never)]
    fn native_gzip(&self, out: &mut dyn Write) -> io::Result<()> {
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
            self.line(Target::Direct(&mut stream))?;
        }
        stream.finish()?.flush()
    }

    fn line(&self, target: Target<'_>) -> io::Result<()> {
        let mut buffer = Blocks::gzip(target, self.sample_count());
        self.serial(&mut buffer)?;
        buffer.write_all(b"\n")?;
        buffer.flush()
    }

    #[inline(never)]
    fn pipeline(&self, stream: &mut dyn Write) -> io::Result<()> {
        pipeline::run(
            "vrf-json",
            |send| self.line(Target::Queue(send)),
            |receive| {
                let Some(blocks) = receive else {
                    return self.line(Target::Direct(stream));
                };
                while blocks.write_next(stream)? {}
                Ok(())
            },
        )
    }
}
