pub(crate) mod error;
pub(crate) mod input;

use crate::algorithm::{
    Algorithm, Bitknit, BitknitState, Kraken, Leviathan, Lzna, LznaState, Mermaid, repeat_match,
};
use crate::decoder::Core;
use crate::ooz::error::{ErrorContext, OozError, Res, ResultBuilder, WithContext};
use crate::ooz::input::{Input, Reader};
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

/// Header in front of each 256 KiB block.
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
            DecoderType::Lzna | DecoderType::Bitknit => SMALL_BLOCK,
            _ => LARGE_BLOCK,
        }
    }
}

/// Additional header in front of each large or small block ("quantum").
#[derive(Debug)]
pub enum QuantumHeader {
    Compressed { compressed_size: usize },
    WholeMatch { whole_match_distance: usize },
    Memset { value: u8 },
    Uncompressed,
}

/// Decompresses one independent Oodle stream per read call. Adaptive
/// probability models persist across quanta within that call only.
pub struct Extractor {
    pos: u64,
    header: BlockHeader,
    bitknit_state: Option<BitknitState>,
    lzna_state: Option<LznaState>,
    scratch: Box<[u8]>,
    tmp: Box<[u8]>,
}

impl Extractor {
    pub fn new() -> Extractor {
        Extractor {
            pos: 0,
            header: Default::default(),
            bitknit_state: None,
            lzna_state: None,
            scratch: vec![0; LARGE_BLOCK].into_boxed_slice(),
            tmp: vec![0; LARGE_BLOCK].into_boxed_slice(),
        }
    }

    /// Fill `output` from one stream. Pass the exact uncompressed size.
    /// A [`std::io::BufReader`] can reduce small header reads for files.
    pub fn read<In: Read>(&mut self, input: &mut In, output: &mut [u8]) -> Result<usize, OozError> {
        self.read_sync(&mut Reader::new(input), output)
    }

    /// Decode directly from a byte slice. Pass the exact uncompressed size.
    pub fn read_from_slice(
        &mut self,
        mut input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, OozError> {
        self.read_sync(&mut input, output)
    }

    fn read_sync(&mut self, input: &mut impl Input, output: &mut [u8]) -> Res<usize> {
        self.pos = 0;
        self.lzna_state = None;
        self.bitknit_state = None;
        let mut offset = 0;
        while offset < output.len() {
            if offset % LARGE_BLOCK == 0 {
                self.header = self.parse_header(input)?;
            }
            let len = self.header.block_size().min(output.len() - offset);
            self.extract_block(input, &mut output[..offset + len], offset)?;
            offset += len;
        }
        Ok(offset)
    }

    fn extract_block(
        &mut self,
        input: &mut impl Input,
        output: &mut [u8],
        offset: usize,
    ) -> Res<()> {
        let len = output.len() - offset;
        let quantum = if self.header.uncompressed {
            QuantumHeader::Uncompressed
        } else {
            self.parse_quantum_header(input)?
        };
        log::debug!("Parsed quantum {:?}", quantum);
        match quantum {
            QuantumHeader::Compressed { compressed_size } => {
                self.assert(
                    !self.header.use_checksums,
                    "checksummed quantum unsupported",
                )?;
                let data = input.read_slice(compressed_size)?;
                self.pos += compressed_size as u64;
                let used = match self.header.decoder_type {
                    DecoderType::Kraken => self.decode_quantum(data, output, offset, len, Kraken),
                    DecoderType::Mermaid => self.decode_quantum(data, output, offset, len, Mermaid),
                    DecoderType::Leviathan => {
                        self.decode_quantum(data, output, offset, len, Leviathan)
                    }
                    DecoderType::Bitknit => {
                        if self.header.restart_decoder {
                            self.bitknit_state = Some(BitknitState::new());
                            self.header.restart_decoder = false;
                        }
                        let state = self
                            .bitknit_state
                            .as_mut()
                            .msg_of(&"Bitknit uninitialized")?;
                        Bitknit::new(data, output, state, offset).decode()
                    }
                    DecoderType::Lzna => {
                        if self.header.restart_decoder {
                            self.lzna_state = Some(LznaState::new());
                            self.header.restart_decoder = false;
                        }
                        let state = self.lzna_state.as_mut().msg_of(&"Lzna uninitialized")?;
                        Lzna::new(data, output, offset).decode_quantum(state)
                    }
                }
                .at(self)?;
                self.assert_eq(used, compressed_size)?;
            }
            QuantumHeader::WholeMatch {
                whole_match_distance,
            } => {
                repeat_match(output, offset, whole_match_distance, len)?;
            }
            QuantumHeader::Memset { value } => output[offset..].fill(value),
            QuantumHeader::Uncompressed => {
                input.read_to(&mut output[offset..]).at(self)?;
                self.pos += len as u64;
            }
        }
        Ok(())
    }

    fn parse_header(&mut self, input: &mut impl Input) -> Res<BlockHeader> {
        let [b1, b2] = self.read_bytes(input)?;
        self.assert_eq(b1 & 0x3f, 0x0c)?;
        Ok(BlockHeader {
            restart_decoder: b1 & 0x80 != 0,
            uncompressed: b1 & 0x40 != 0,
            decoder_type: self.decoder_type(b2 & 0x7f)?,
            use_checksums: b2 & 0x80 != 0,
        })
    }

    fn parse_quantum_header(&mut self, input: &mut impl Input) -> Res<QuantumHeader> {
        let block = self.header.block_size();
        let word = if block == SMALL_BLOCK {
            usize::from(u16::from_be_bytes(self.read_bytes(input)?))
        } else {
            let [a, b, c] = self.read_bytes(input)?;
            u32::from_be_bytes([0, a, b, c]) as usize
        };
        let size = (word & (block - 1)) + 1;
        if size < block {
            return Ok(QuantumHeader::Compressed {
                compressed_size: size,
            });
        }
        match (block, word / block) {
            (SMALL_BLOCK, 0) => Ok(QuantumHeader::WholeMatch {
                whole_match_distance: self.parse_whole_match(input)?,
            }),
            (_, 1) => {
                let [value] = self.read_bytes(input)?;
                Ok(QuantumHeader::Memset { value })
            }
            (SMALL_BLOCK, 2) => Ok(QuantumHeader::Uncompressed),
            _ => self.raise(format!("Invalid quantum header {word}"))?,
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

    fn parse_whole_match(&mut self, input: &mut impl Input) -> Res<usize> {
        let v = usize::from(u16::from_be_bytes(self.read_bytes(input)?));
        if v >= 0x8000 {
            return Ok(v - 0x8000 + 1);
        }
        // The extension is base 128. A continuation contributes 128..255,
        // a final byte 0..127, above the initial 15 bits. Check the scaled
        // digits as well as the sum, including on 32-bit targets.
        let mut distance = v + 0x8001;
        let mut scale = 1usize << 15;
        loop {
            let [byte] = self.read_bytes(input)?;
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

    fn read_bytes<const N: usize>(&mut self, input: &mut impl Input) -> Res<[u8; N]> {
        let mut bytes = [0; N];
        input.read_to(&mut bytes)?;
        self.pos += N as u64;
        Ok(bytes)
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
    #[cfg(feature = "verbose_errors")]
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

    fn distance(mut input: &[u8]) -> Res<usize> {
        Extractor::new().parse_whole_match(&mut input)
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

    struct OneByte<'a>(&'a [u8]);

    impl Read for OneByte<'_> {
        fn read(&mut self, dst: &mut [u8]) -> std::io::Result<usize> {
            let n = dst.len().min(1);
            self.0.read(&mut dst[..n])
        }
    }

    #[test]
    fn raw_fill_and_compressed_blocks_can_share_a_stream() {
        let mut input = vec![0x0c, 6, 7, 255, 255, 123]; // large fill
        input.extend([0x4c, 10]); // raw block
        input.extend(vec![34; LARGE_BLOCK]);
        input.extend([0x0c, 6, 0, 0, 7, 0x80, 0, 5]);
        input.extend(b"hello");
        let mut expected = vec![123; LARGE_BLOCK];
        expected.extend(vec![34; LARGE_BLOCK]);
        expected.extend(b"hello");
        let mut out = vec![0; expected.len()];
        let mut extractor = Extractor::new();
        for cut in [0, 1, 3, 5, 7, 10, LARGE_BLOCK, input.len() - 1] {
            assert!(extractor.read_from_slice(&input[..cut], &mut out).is_err());
            assert!(
                extractor
                    .read(&mut OneByte(&input[..cut]), &mut out)
                    .is_err()
            );
        }
        let used = input.len();
        input.extend(b"unread");
        assert_eq!(
            extractor.read_from_slice(&input, &mut out).unwrap(),
            out.len()
        );
        assert_eq!(out, expected);
        out.fill(0);
        let mut stream = OneByte(&input);
        assert_eq!(extractor.read(&mut stream, &mut out).unwrap(), out.len());
        assert_eq!(extractor.pos, used as u64);
        assert_eq!(stream.0, b"unread");
        assert_eq!(out, expected);
    }

    #[test]
    fn sixteen_small_quanta_precede_the_next_block_header() {
        for kind in [5, 11] {
            let mut input = vec![0x0c, kind];
            let mut out = vec![0; LARGE_BLOCK + 1];
            for i in 0..16 {
                input.extend([0x7f, 0xff, i]);
            }
            input.extend([0x0c, 12, 7, 255, 255, 57]);
            let mut codec = Extractor::new();
            assert_eq!(codec.read_from_slice(&input, &mut out).unwrap(), out.len());
            for (i, block) in out[..LARGE_BLOCK].chunks_exact(SMALL_BLOCK).enumerate() {
                assert!(block.iter().all(|&b| b == i as u8));
            }
            assert_eq!(out[LARGE_BLOCK], 57);
        }
    }
}
