pub(crate) mod error;
pub(crate) mod input;

use crate::algorithm::{Algorithm, Leviathan};
use crate::algorithm::{Bitknit, BitknitState, Kraken};
use crate::algorithm::{Lzna, LznaState};
use crate::algorithm::{Mermaid, repeat_match};
use crate::decoder::Core;
use crate::ooz::error::End::{Idx, Len};
use crate::ooz::error::{ErrorContext, OozError, Res, ResultBuilder, WithContext};
use crate::ooz::input::{Input, Slice};
use futures::FutureExt;
use std::io::Read;

#[derive(Debug, Default)]
pub enum DecoderType {
    #[default]
    Lzna = 0x5,
    Kraken = 0x6,
    Mermaid = 0xA,
    Bitknit = 0xB,
    Leviathan = 0xC,
}

/// Header in front of each 256k block
#[derive(Debug, Default)]
pub struct BlockHeader {
    /// Type of decoder used
    pub decoder_type: DecoderType,

    /// Whether to restart the decoder
    pub restart_decoder: bool,

    /// Whether this block is uncompressed
    pub uncompressed: bool,

    /// Whether this block uses checksums.
    pub use_checksums: bool,
}

pub(crate) const SMALL_BLOCK: usize = 0x4000;
pub(crate) const LARGE_BLOCK: usize = 0x40000;

impl BlockHeader {
    fn block_size(&self) -> usize {
        match self.decoder_type {
            DecoderType::Lzna => SMALL_BLOCK,
            DecoderType::Bitknit => SMALL_BLOCK,
            _ => LARGE_BLOCK,
        }
    }
}

/// Additional header in front of each large or small block ("quantum").
#[derive(Debug)]
pub enum QuantumHeader {
    Compressed {
        /// The compressed size of this quantum. If this value is 0 it means
        /// the quantum is a special quantum such as memset.
        compressed_size: usize,
    },
    WholeMatch {
        // Whether the whole block matched a previous block
        whole_match_distance: usize,
    },
    Memset {
        value: u8,
    },
    Uncompressed,
}

/// Decompresses one independent Oodle stream per read call. Adaptive
/// probability models persist across quanta within that call only.
pub struct Extractor {
    pos: usize,
    header: BlockHeader,
    bitknit_state: Option<BitknitState>,
    lzna_state: Option<LznaState>,
    scratch: Box<[u8; LARGE_BLOCK]>,
    tmp: Box<[u8; LARGE_BLOCK]>,
    buf: bytes::BytesMut,
}

impl Extractor {
    pub fn new() -> Extractor {
        Extractor {
            pos: 0,
            header: Default::default(),
            bitknit_state: None,
            lzna_state: None,
            scratch: Box::new([0; LARGE_BLOCK]),
            tmp: Box::new([0; LARGE_BLOCK]),
            buf: bytes::BytesMut::zeroed(LARGE_BLOCK),
        }
    }
}

impl Extractor {
    /// Extracts from an instance of [`std::io::Read`]
    ///
    /// Input is assumed to be buffered; wrapping unbuffered input with [`std::io::BufReader`] may improve performance
    ///
    /// `output` should be exactly large enough to hold the uncompressed data
    pub fn read<In: Read>(&mut self, input: &mut In, output: &mut [u8]) -> Result<usize, OozError> {
        self.read_sync(input, output)
    }

    /// Extracts from a byte slice
    ///
    /// `output` should be exactly large enough to hold the uncompressed data
    pub fn read_from_slice(&mut self, input: &[u8], output: &mut [u8]) -> Result<usize, OozError> {
        self.read_sync(&mut Slice { buf: input, pos: 0 }, output)
    }
}

impl Extractor {
    fn read_sync<R: AsRef<[u8]>, In: Input<R>>(
        &mut self,
        input: &mut In,
        output: &mut [u8],
    ) -> Result<usize, OozError> {
        self.pos = 0;
        self.lzna_state = None;
        self.bitknit_state = None;
        log::debug!("reading to buf with size {}", output.len());
        let mut bytes_written = 0;
        while bytes_written < output.len() {
            if (bytes_written & 0x3FFFF) == 0 {
                self.parse_header(input)
                    .now_or_never()
                    .expect("Read is not async")?
            }
            log::debug!("Parsed header {:?}", self.header);
            match self
                .extract_block(input, output, bytes_written)
                .now_or_never()
                .expect("Read is not async")?
            {
                0 => break,
                count => {
                    bytes_written += count;
                }
            }
        }
        log::debug!("Output filled. Wrote {} bytes", bytes_written);
        Ok(bytes_written)
    }

    async fn extract_block<S: AsRef<[u8]>, In: Input<S>>(
        &mut self,
        input: &mut In,
        output: &mut [u8],
        offset: usize,
    ) -> Res<usize> {
        let dst_bytes_left = std::cmp::min(output.len() - offset, self.header.block_size());

        if self.header.uncompressed {
            let out = self.slice_mut(output, offset, Len(dst_bytes_left))?;
            input.read_to(out).await.at(self)?;
            self.pos += dst_bytes_left;
            return Ok(out.len());
        }

        let quantum = self.parse_quantum_header(input).await?;
        log::debug!("Parsed quantum {:?}", quantum);
        match quantum {
            QuantumHeader::Compressed {
                compressed_size, ..
            } => {
                self.assert(
                    !self.header.use_checksums,
                    "checksummed quantum unsupported",
                )?;
                let slice = input.read_slice(&mut self.buf, compressed_size).await?;
                let input = slice.as_ref();
                self.pos += compressed_size;
                let bytes_read = match self.header.decoder_type {
                    DecoderType::Kraken => {
                        self.decode_quantum(input, output, offset, dst_bytes_left, Kraken)
                    }
                    DecoderType::Mermaid => {
                        self.decode_quantum(input, output, offset, dst_bytes_left, Mermaid)
                    }
                    DecoderType::Leviathan => {
                        self.decode_quantum(input, output, offset, dst_bytes_left, Leviathan)
                    }
                    DecoderType::Bitknit => {
                        if self.header.restart_decoder {
                            self.bitknit_state = Some(BitknitState::new());
                            self.header.restart_decoder = false;
                        }
                        let out = self.slice_mut(output, 0, Idx(offset + dst_bytes_left))?;
                        let state = self
                            .bitknit_state
                            .as_mut()
                            .msg_of(&"Bitknit uninitialized")?;
                        let mut bitknit = Bitknit::new(input, out, state, offset);
                        bitknit.decode()
                    }
                    DecoderType::Lzna => {
                        if self.header.restart_decoder {
                            self.lzna_state = Some(LznaState::new());
                            self.header.restart_decoder = false;
                        }
                        let out = self.slice_mut(output, 0, Idx(offset + dst_bytes_left))?;
                        let state = self.lzna_state.as_mut().msg_of(&"Lzna uninitialized")?;
                        Lzna::new(input, out, offset).decode_quantum(state)
                    }
                }
                .at(self)?;
                self.assert_eq(bytes_read, compressed_size)?;
                log::debug!(
                    "Extracted {} bytes from {}",
                    dst_bytes_left,
                    compressed_size
                );
                Ok(dst_bytes_left)
            }
            QuantumHeader::WholeMatch {
                whole_match_distance,
            } => {
                repeat_match(output, offset, whole_match_distance, dst_bytes_left)?;
                Ok(dst_bytes_left)
            }
            QuantumHeader::Memset { value } => {
                // no test coverage
                self.slice_mut(output, offset, Len(dst_bytes_left))?
                    .fill(value);
                log::debug!("Set block to {}", value);
                Ok(dst_bytes_left)
            }
            QuantumHeader::Uncompressed => {
                // no test coverage
                let out = self.slice_mut(output, offset, Len(dst_bytes_left))?;
                input.read_to(out).await.at(self)?;
                self.pos += dst_bytes_left;
                Ok(dst_bytes_left)
            }
        }
    }

    async fn parse_header<S: AsRef<[u8]>, In: Input<S>>(&mut self, input: &mut In) -> Res<()> {
        let [b1, b2] = self.read_bytes(input, 2).await.at(self)?;
        if ((b1 & 0xF) != 0xC) || (((b1 >> 4) & 3) != 0) {
            self.raise(format!("Invalid header {:X}", u16::from_le_bytes([b1, b2])))?
        } else {
            self.header = BlockHeader {
                restart_decoder: (b1 >> 7) & 1 == 1,
                uncompressed: (b1 >> 6) & 1 == 1,
                decoder_type: self.decoder_type(b2 & 0x7F).at(self)?,
                use_checksums: (b2 >> 7) != 0,
            };
            Ok(())
        }
    }

    async fn parse_quantum_header<S: AsRef<[u8]>, In: Input<S>>(
        &mut self,
        input: &mut In,
    ) -> Res<QuantumHeader> {
        if self.header.block_size() == LARGE_BLOCK {
            let v = usize::from_be_bytes(self.read_bytes(input, 3).await?);
            let size = v & 0x3FFFF;
            if size != 0x3FFFF {
                Ok(QuantumHeader::Compressed {
                    compressed_size: size + 1,
                    // flag1: ((v >> 18) & 1) == 1,
                    // flag2: ((v >> 19) & 1) == 1,
                    // checksum: if self.header.use_checksums {
                    //     u32::from_be_bytes(self.read_bytes(input, 3).await?)
                    // } else {
                    //     0
                    // },
                })
            } else if (v >> 18) == 1 {
                let [value] = self.read_bytes(input, 1).await?;
                Ok(QuantumHeader::Memset { value })
            } else {
                self.raise(format!("Invalid header data {}", v))?
            }
        } else {
            let v = u16::from_be_bytes(self.read_bytes(input, 2).await?);
            let size = v & 0x3FFF;
            if size != 0x3FFF {
                Ok(QuantumHeader::Compressed {
                    compressed_size: usize::from(size + 1),
                    // flag1: (v >> 14) & 1 == 1,
                    // flag2: (v >> 15) & 1 == 1,
                    // checksum: if self.header.use_checksums {
                    //     u32::from_be_bytes(self.read_bytes(input, 3).await?)
                    // } else {
                    //     0
                    // },
                })
            } else {
                match v >> 14 {
                    0 => Ok(QuantumHeader::WholeMatch {
                        whole_match_distance: self.parse_whole_match(input).await?,
                    }),
                    1 => {
                        let [value] = self.read_bytes(input, 1).await?;
                        Ok(QuantumHeader::Memset { value })
                    }
                    2 => Ok(QuantumHeader::Uncompressed),
                    _ => self.raise(format!("unexpected match type {}", v))?,
                }
            }
        }
    }

    fn decoder_type(&mut self, value: u8) -> Res<DecoderType> {
        match value {
            0x5 => Ok(DecoderType::Lzna),
            0x6 => Ok(DecoderType::Kraken),
            0xA => Ok(DecoderType::Mermaid),
            0xB => Ok(DecoderType::Bitknit),
            0xC => Ok(DecoderType::Leviathan),
            _ => self.raise(format!("Unknown decoder type {:X}", value))?,
        }
    }

    async fn parse_whole_match<S: AsRef<[u8]>, In: Input<S>>(
        &mut self,
        input: &mut In,
    ) -> Res<usize> {
        let v = usize::from_be_bytes(self.read_bytes(input, 2).await?);
        if v >= 0x8000 {
            return Ok(v - 0x8000 + 1);
        }
        // The extension is base 128. A continuation contributes 128..255,
        // a final byte 0..127, above the initial 15 bits. Check the scaled
        // digits as well as the sum, including on 32-bit targets.
        let mut distance = v + 0x8001;
        let mut scale = 1usize << 15;
        loop {
            let [byte] = self.read_bytes(input, 1).await?;
            distance = usize::from(byte ^ 0x80)
                .checked_mul(scale)
                .and_then(|digit| distance.checked_add(digit))
                .msg_of(&"whole match distance overflow")?;
            if byte >= 0x80 {
                return Ok(distance);
            }
            // The checked product above just used a multiplier >= 128.
            scale *= 128;
        }
    }

    async fn read_bytes<const N: usize, S: AsRef<[u8]>, In: Input<S>>(
        &mut self,
        input: &mut In,
        to_read: usize,
    ) -> Res<[u8; N]> {
        self.assert_le(to_read, N)?;
        self.pos += to_read;
        input.read_array(to_read).await
    }

    fn decode_quantum<T: Algorithm>(
        &mut self,
        input: &[u8],
        output: &mut [u8],
        offset: usize,
        dst_bytes_left: usize,
        algorithm: T,
    ) -> Res<usize> {
        Core::new(
            input,
            output,
            self.scratch.as_mut(),
            self.tmp.as_mut(),
            offset,
            dst_bytes_left,
        )
        .decode_quantum(algorithm)
    }
}

impl ErrorContext for Extractor {
    fn describe(&self) -> Option<String> {
        Some(format!(
            "block header: {:?}, input bytes read: {}",
            self.header, self.pos
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn distance(input: &[u8]) -> Res<usize> {
        Extractor::new()
            .parse_whole_match(&mut Slice { buf: input, pos: 0 })
            .now_or_never()
            .expect("synchronous input")
    }

    #[test]
    fn whole_match_decodes_both_distance_forms_and_rejects_missing_digits() {
        for (input, expected) in [
            (&[0x80, 0][..], 1),
            (&[0xff, 0xff], 0x8000),
            (&[0, 0, 0x80], 0x8001),
            (&[0x7f, 0xff, 0xff], 0x10000 + (127 << 15)),
            (&[0, 0, 1, 0x82], 0x8001 + (129 << 15) + (2 << 22)),
        ] {
            assert_eq!(distance(input).expect("valid distance"), expected);
        }
        assert!(distance(&[0, 0]).is_err());
        assert!(distance(&[0, 0, 1]).is_err());
    }

    #[test]
    fn oversized_whole_match_distance_is_an_error_in_every_profile() {
        let mut digits = vec![0; 14];
        digits.push(0x80);
        assert!(distance(&digits).is_err());
    }

    #[test]
    fn a_whole_match_grows_its_history_regardless_of_output_prefill() {
        let seed: Vec<_> = (0..SMALL_BLOCK).map(|i| i as u8).collect();
        let mut extractor = Extractor::new();
        for kind in [5, 11] {
            for distance in [1, 3, 4, 7, 8, 16, 19, 20, SMALL_BLOCK] {
                let mut input = vec![0x8c, kind, 0xbf, 0xff];
                input.extend(&seed);
                input.extend([0x3f, 0xff]);
                input.extend((0x7fff + distance as u16).to_be_bytes());
                let mut expected = seed.clone();
                for _ in 0..19 {
                    expected.push(expected[expected.len() - distance]);
                }
                let mut out = vec![0xab; expected.len()];
                let count = extractor.read_from_slice(&input, &mut out).unwrap();
                assert_eq!(count, expected.len());
                assert_eq!(&out[SMALL_BLOCK..], &expected[SMALL_BLOCK..]);
                out.fill(0xcd);
                let count = extractor.read(&mut input.as_slice(), &mut out).unwrap();
                assert_eq!(count, expected.len());
                assert_eq!(out, expected);
            }
        }
    }

    #[test]
    fn a_new_archive_cannot_reuse_the_previous_bitknit_model() {
        let mut input = [0x8c, 11, 0, 7, 0x10, 0x04, 0x10, 0, 0xcd, 0xab, 0x34, 0x12];
        let mut out = [0; 5];
        let mut extractor = Extractor::new();
        extractor.read_from_slice(&input, &mut out).unwrap();
        input[0] = 0x0c;
        assert!(extractor.read(&mut input.as_slice(), &mut out).is_err());
    }

    #[test]
    fn a_new_archive_cannot_reuse_the_previous_lzna_model() {
        let mut input = [0x8c, 5, 0, 5, 1, 2, 0xab, 0xcd, 0x12, 0x34];
        let mut out = [0; 9];
        let mut extractor = Extractor::new();
        extractor.read(&mut input.as_slice(), &mut out).unwrap();
        input[0] = 0x0c;
        assert!(extractor.read_from_slice(&input, &mut out).is_err());
    }

    #[test]
    fn an_unsupported_checksum_cannot_be_taken_for_payload() {
        let mut input = vec![0x0c, 6, 0, 0, 7, 0x80, 0, 5];
        input.extend(b"hello");
        let mut out = [0; 5];
        let mut extractor = Extractor::new();
        extractor.read_from_slice(&input, &mut out).unwrap();
        assert_eq!(&out, b"hello");
        input[1] |= 0x80;
        assert!(extractor.read_from_slice(&input, &mut out).is_err());
    }
}
