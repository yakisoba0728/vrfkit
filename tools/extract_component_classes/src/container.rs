//! One IoStore container: its `.utoc` parsed, its `.ucas` read on demand.
//! Read-only: `File::open` asks for read access and, on Windows, shares read,
//! write and delete, so the game or its patcher is never locked out. Reading
//! part of a chunk decompresses only the blocks it touches, which keeps a scan
//! of every package header to a fraction of the 30 GB of `.ucas`.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::reader::{Error, Result, fail};
use crate::toc::{Toc, parse_toc};

pub struct Container {
    /// File stem, e.g. `pakchunk0-WindowsClient`.
    pub name: String,
    pub ucas_path: PathBuf,
    pub toc: Toc,
}

impl Container {
    pub fn open(utoc_path: &Path) -> Result<Container> {
        let bytes =
            std::fs::read(utoc_path).map_err(|e| Error(format!("{}: {e}", utoc_path.display())))?;
        let toc = parse_toc(&bytes).map_err(|e| Error(format!("{}: {e}", utoc_path.display())))?;
        let name = utoc_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(Container {
            name,
            ucas_path: utoc_path.with_extension("ucas"),
            toc,
        })
    }

    pub fn open_ucas(&self) -> Result<File> {
        File::open(&self.ucas_path).map_err(|e| Error(format!("{}: {e}", self.ucas_path.display())))
    }

    /// The first `limit` bytes of chunk `entry`, or all of a shorter chunk.
    pub fn read_chunk(
        &self,
        ucas: &mut (impl Read + Seek),
        entry: usize,
        limit: u64,
    ) -> Result<Vec<u8>> {
        let Some(chunk) = self.toc.chunks.get(entry) else {
            return fail(format!("{}: chunk {entry} out of range", self.name));
        };
        let want = chunk.length.min(limit);
        if want == 0 {
            return Ok(Vec::new());
        }
        let block_size = u64::from(self.toc.block_size);
        let first = chunk.offset / block_size;
        let last = (chunk.offset + want - 1) / block_size;
        // Grown a block at a time, each reservation checked: `chunk.length` and
        // the block count come from the TOC, so sizing the buffer from them up
        // front would let a corrupt entry abort the process.
        let mut out = Vec::new();
        for index in first..=last {
            let block = self.read_block(ucas, index as usize)?;
            // Intermediate blocks must exactly fill their virtual stride; the
            // last touched block only needs to reach the requested prefix end.
            let required =
                usize::try_from((chunk.offset + want - index * block_size).min(block_size))
                    .map_err(|_| {
                        Error(format!("{}: block span exceeds address space", self.name))
                    })?;
            if block.len() < required || (index < last && block.len() > required) {
                return fail(format!(
                    "{}: block {index} needs {required} virtual bytes, decoded {}",
                    self.name,
                    block.len()
                ));
            }
            out.try_reserve(block.len()).map_err(|_| {
                Error(format!(
                    "{}: cannot reserve {} bytes for block {index}",
                    self.name,
                    block.len()
                ))
            })?;
            out.extend_from_slice(&block);
        }
        let start = (chunk.offset - first * block_size) as usize;
        let end = start + want as usize;
        if end > out.len() {
            return fail(format!(
                "{}: chunk {entry} needs {end} bytes of its blocks, they hold {}",
                self.name,
                out.len()
            ));
        }
        out.truncate(end);
        out.drain(..start);
        Ok(out)
    }

    fn read_block(&self, ucas: &mut (impl Read + Seek), index: usize) -> Result<Vec<u8>> {
        let Some(block) = self.toc.blocks.get(index) else {
            return fail(format!("{}: block {index} out of range", self.name));
        };
        let mut raw = vec![0u8; block.compressed_size as usize];
        ucas.seek(SeekFrom::Start(block.offset))
            .and_then(|_| ucas.read_exact(&mut raw))
            .map_err(|e| {
                Error(format!(
                    "{}: block {index} at {}: {e}",
                    self.name, block.offset
                ))
            })?;
        match self.toc.method_name(block.method)? {
            None => {
                if block.compressed_size != block.uncompressed_size {
                    return fail(format!(
                        "{}: stored block {index} is {} bytes but declares {} uncompressed",
                        self.name, block.compressed_size, block.uncompressed_size
                    ));
                }
                Ok(raw)
            }
            Some("Oodle") => {
                let size = block.uncompressed_size as usize;
                let (decoded, unread) = inflate_oodle(&raw, size)
                    .map_err(|e| Error(format!("{}: block {index}: Oodle: {e}", self.name)))?;
                if unread != 0 {
                    return fail(format!(
                        "{}: block {index}: Oodle left {unread} of {} compressed bytes unread",
                        self.name,
                        raw.len()
                    ));
                }
                Ok(decoded)
            }
            Some(other) => fail(format!(
                "{}: block {index} uses compression method {other:?}, which this tool does not read",
                self.name
            )),
        }
    }
}

/// Decode one Oodle block to exactly `size` bytes and count the input bytes the
/// codec never read. The codec panics on some corrupt streams (asserts, slice
/// indexing), and a panic here would abort the scan's whole worker scope, so
/// the call is a `catch_unwind` boundary: the output buffer and extractor
/// live inside it, a panic becomes an error naming it, and no half-written
/// buffer escapes. The reservation is fallible for the same reason the rest of
/// this file's are: `size` is the TOC's claim.
fn inflate_oodle(raw: &[u8], size: usize) -> std::result::Result<(Vec<u8>, usize), String> {
    guard_codec(|| {
        let mut decoded = Vec::new();
        decoded
            .try_reserve_exact(size)
            .map_err(|_| format!("cannot reserve {size} bytes"))?;
        decoded.resize(size, 0);
        // A fresh extractor per block (it keeps decoder state across calls),
        // and `read` over a slice so unread input shows.
        let mut unread: &[u8] = raw;
        let n = oozextract::Extractor::new()
            .read(&mut unread, &mut decoded)
            .map_err(|e| format!("{e:?}"))?;
        if n != size {
            return Err(format!("decompressed to {n} bytes, declares {size}"));
        }
        Ok((decoded, unread.len()))
    })
}

/// The panic boundary of [`inflate_oodle`], separate so a test can drive a
/// closure that is known to panic: whether a given corrupt stream panics or
/// returns `Err` is the codec's choice and may change between versions.
fn guard_codec<T>(
    decode: impl FnOnce() -> std::result::Result<T, String> + std::panic::UnwindSafe,
) -> std::result::Result<T, String> {
    match std::panic::catch_unwind(decode) {
        Ok(result) => result,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic payload".to_owned());
            Err(format!("decoder panicked: {message}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toc::tests::{TocSpec, build_toc, one_chunk_toc};
    use std::io::Cursor as IoCursor;

    fn container(spec: &TocSpec) -> Container {
        let toc = parse_toc(&build_toc(spec)).unwrap();
        Container {
            name: "t".to_owned(),
            ucas_path: PathBuf::new(),
            toc,
        }
    }

    /// Stored (uncompressed) 8-byte blocks, chunk 0 at stream offset 4 spanning
    /// three of them, so a read starts mid-block and crosses two boundaries.
    fn stored() -> (Container, Vec<u8>) {
        let blocks = [(0, 8, 8, 0), (8, 8, 8, 0), (16, 8, 8, 0), (24, 8, 8, 0)];
        let spec = one_chunk_toc(1, (4, 18), 8, vec![], &blocks);
        (container(&spec), (0u8..32).collect())
    }

    #[test]
    fn a_chunk_is_cut_out_of_the_blocks_it_spans() {
        let (c, ucas) = stored();
        let mut f = IoCursor::new(ucas);
        assert_eq!(
            c.read_chunk(&mut f, 0, u64::MAX).unwrap(),
            (4u8..22).collect::<Vec<_>>()
        );
        assert_eq!(c.read_chunk(&mut f, 0, 3).unwrap(), [4, 5, 6]);
    }

    /// The TOC's chunk length is untrusted: a 40-bit length must fail on the
    /// blocks actually present, never size a buffer from the claim.
    #[test]
    fn a_huge_declared_chunk_length_is_an_error_not_an_allocation() {
        let (mut c, ucas) = stored();
        c.toc.chunks[0].length = (1 << 40) - 1;
        let mut f = IoCursor::new(ucas);
        let err = c.read_chunk(&mut f, 0, u64::MAX).unwrap_err();
        assert!(err.0.contains("out of range"), "{err}");
    }

    #[test]
    fn a_short_ucas_is_an_error() {
        let (c, mut ucas) = stored();
        ucas.truncate(20);
        let mut f = IoCursor::new(ucas);
        assert!(c.read_chunk(&mut f, 0, u64::MAX).is_err());
    }

    #[test]
    fn a_short_intermediate_block_cannot_fill_its_gap_from_the_next_block() {
        // Given the recorded stride-8 blocks with decoded lengths 4 and 8.
        let spec = one_chunk_toc(1, (0, 12), 8, vec![], &[(0, 4, 4, 0), (4, 8, 8, 0)]);
        let c = container(&spec);
        let mut f = IoCursor::new((0u8..12).collect::<Vec<_>>());
        // When reading the entire chunk.
        let result = c.read_chunk(&mut f, 0, u64::MAX);
        // Then the virtual gap is rejected, not filled by the next block.
        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn an_oversized_intermediate_block_cannot_shift_the_following_block() {
        // Given a stride-8 chunk with decoded block lengths 12 and 8.
        let spec = one_chunk_toc(1, (0, 12), 8, vec![], &[(0, 12, 12, 0), (12, 8, 8, 0)]);
        let c = container(&spec);
        let mut f = IoCursor::new((0u8..20).collect::<Vec<_>>());
        // When the read crosses the first virtual block boundary.
        let result = c.read_chunk(&mut f, 0, u64::MAX);
        // Then excess bytes cannot replace the following block's bytes.
        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn a_partial_read_crossing_a_short_block_is_rejected() {
        // Given a read beginning inside the short intermediate block.
        let spec = one_chunk_toc(1, (2, 10), 8, vec![], &[(0, 4, 4, 0), (4, 8, 8, 0)]);
        let c = container(&spec);
        let mut f = IoCursor::new((0u8..12).collect::<Vec<_>>());
        // When the prefix reaches into the next block.
        let result = c.read_chunk(&mut f, 0, 8);
        // Then the first block's missing virtual bytes remain an error.
        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn a_partial_read_within_a_short_block_is_valid() {
        // Given the same short intermediate block.
        let spec = one_chunk_toc(1, (2, 10), 8, vec![], &[(0, 4, 4, 0), (4, 8, 8, 0)]);
        let c = container(&spec);
        let mut f = IoCursor::new((0u8..4).collect::<Vec<_>>());
        // When the requested prefix ends at the available decoded boundary.
        let bytes = c.read_chunk(&mut f, 0, 2).unwrap();
        // Then only the requested bytes are returned; block 1 is never read.
        assert_eq!(bytes, [2, 3]);
    }

    #[test]
    fn a_short_final_block_supplies_the_chunk_tail() {
        // Given a complete intermediate block and a four-byte final block.
        let spec = one_chunk_toc(1, (2, 10), 8, vec![], &[(0, 8, 8, 0), (8, 4, 4, 0)]);
        let c = container(&spec);
        let mut f = IoCursor::new((0u8..12).collect::<Vec<_>>());
        // When reading through the short final block.
        let bytes = c.read_chunk(&mut f, 0, u64::MAX).unwrap();
        // Then the chunk has its exact virtual bytes.
        assert_eq!(bytes, (2u8..12).collect::<Vec<_>>());
    }

    #[test]
    fn a_stored_block_whose_sizes_disagree_is_an_error() {
        let (mut c, ucas) = stored();
        c.toc.blocks[1].uncompressed_size = 9;
        let mut f = IoCursor::new(ucas);
        assert!(c.read_chunk(&mut f, 0, u64::MAX).is_err());
    }

    /// One Oodle block: an eight-byte uncompressed Kraken block (header
    /// `0x4C 0x06`), then `unread` bytes inside the compressed size the codec
    /// never reaches.
    fn oodle(unread: usize) -> (Container, Vec<u8>) {
        let mut ucas = vec![0x4C, 0x06];
        ucas.extend(0u8..8);
        ucas.extend(std::iter::repeat_n(0xAB, unread));
        let spec = one_chunk_toc(1, (0, 8), 8, vec!["Oodle"], &[(0, ucas.len() as u32, 8, 1)]);
        (container(&spec), ucas)
    }

    #[test]
    fn an_oodle_block_the_codec_does_not_read_to_the_end_is_an_error() {
        let (c, ucas) = oodle(0);
        let mut f = IoCursor::new(ucas);
        assert_eq!(
            c.read_chunk(&mut f, 0, u64::MAX).unwrap(),
            (0u8..8).collect::<Vec<_>>()
        );

        let (c, ucas) = oodle(5);
        let mut f = IoCursor::new(ucas);
        let err = c.read_chunk(&mut f, 0, u64::MAX).unwrap_err();
        assert!(err.0.contains("5 of 15"), "{err}");
    }

    /// A corrupt block must come back as an error, never as a panic that takes
    /// the worker scope down. This Mermaid block makes oozextract 0.5.4 panic
    /// (its LZ table asserts `src_used >= 10`); whether it still panics is the
    /// codec's choice, so the boundary itself is pinned below with a closure
    /// that always does.
    #[test]
    fn a_block_that_panics_the_codec_is_an_error() {
        let body = [
            0x0C, 0x0A, 0x00, 0x00, 0x07, 0x88, 0x00, 0x05, 0, 0, 0, 0, 0,
        ];
        let spec = one_chunk_toc(
            1,
            (0, 64),
            64,
            vec!["Oodle"],
            &[(0, body.len() as u32, 64, 1)],
        );
        let c = container(&spec);
        let mut f = IoCursor::new(body.to_vec());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            c.read_chunk(&mut f, 0, u64::MAX)
        }));
        let error = result
            .expect("the panic must not escape read_chunk")
            .unwrap_err();
        assert!(error.0.contains("Oodle"), "{error}");
    }

    #[test]
    fn the_codec_panic_boundary_turns_a_panic_into_an_error() {
        assert_eq!(
            guard_codec::<()>(|| panic!("static message")).unwrap_err(),
            "decoder panicked: static message"
        );
        assert_eq!(
            guard_codec::<()>(|| panic!("formatted {}", 7)).unwrap_err(),
            "decoder panicked: formatted 7"
        );
        assert_eq!(
            guard_codec::<()>(|| std::panic::panic_any(7_u32)).unwrap_err(),
            "decoder panicked: non-string panic payload"
        );
        assert_eq!(
            guard_codec(|| Err::<(), _>("rejected".into())).unwrap_err(),
            "rejected"
        );
        assert_eq!(guard_codec(|| Ok(5_u8)), Ok(5));
    }
}
