#![forbid(unsafe_code)]

use super::{DecodeStats, Pool};
use smallvec::SmallVec;
use vrf_base::BitSpan;
use vrf_decode::{
    DecodeErrorKind as Kind, EffectArrayKind as Effect, EffectBlobError as Error, FieldType,
    effect::decode_effect_blob_json_with_buffer, validate_effect_blob_reader,
};
use vrf_records::FxHashMap;

const KEY_BYTES: usize = 80;
const TEXT_BYTES: usize = 192;
const ENTRIES: usize = 256;

struct Success {
    kind: Effect,
    bits: u32,
    display: Option<String>,
}

/// A validation pass can reuse a display hit. A display pass still needs to
/// decode if the only previous operation was validation. Never memoize errors.
#[derive(Default)]
pub(super) struct Effects {
    verified: FxHashMap<SmallVec<[u8; 64]>, Success>,
}

impl Effects {
    fn hit(&self, key: &[u8], kind: Effect, bits: u32) -> Option<&Success> {
        self.verified
            .get(key)
            .filter(|entry| entry.kind == kind && entry.bits == bits)
    }

    fn remember(&mut self, key: &[u8], kind: Effect, bits: u32, display: Option<String>) {
        if self.verified.len() == ENTRIES {
            self.verified.clear();
        }
        self.verified.insert(
            SmallVec::from_slice(key),
            Success {
                kind,
                bits,
                display,
            },
        );
    }

    pub fn check(&mut self, kind: Effect, span: BitSpan<'_>) -> Result<(), Error> {
        if kind == Effect::Vector || span.byte_len() > KEY_BYTES {
            return validate_effect_blob_reader(kind, span.cursor());
        }
        let bits = span.bit_len() as u32;
        let mut data = [0; KEY_BYTES];
        let key = &mut data[..span.byte_len()];
        span.copy_to(key)?;
        if self.hit(key, kind, bits).is_none() {
            validate_effect_blob_reader(kind, span.cursor())?;
            self.remember(key, kind, bits, None);
        }
        Ok(())
    }

    pub fn render(
        &mut self,
        pool: &mut Pool,
        kind: Effect,
        bytes: &[u8],
        bits: u32,
    ) -> Result<String, Error> {
        let cache = kind != Effect::Vector && bytes.len() <= KEY_BYTES;
        if cache {
            if let Some(text) = self
                .hit(bytes, kind, bits)
                .and_then(|entry| entry.display.as_deref())
            {
                return Ok(pool.copy_text(text));
            }
        }
        let text = decode_effect_blob_json_with_buffer(kind, bytes, bits, |n| pool.text(n))?;
        if cache && text.len() <= TEXT_BYTES {
            self.remember(bytes, kind, bits, Some(text.clone()));
        }
        Ok(text)
    }
}

impl DecodeStats {
    pub(super) fn effect<T>(
        &mut self,
        result: Result<T, Error>,
        group: &str,
        name: &str,
        bits: u32,
    ) -> Option<T> {
        match result {
            Ok(value) => {
                self.effect_blobs_decoded += 1;
                Some(value)
            }
            Err(error) => {
                let kind = match error {
                    Error::BitIo(cause) => Kind::from_bit_error(&cause),
                    Error::MissingTerminator { .. } | Error::PayloadOverread { .. } => Kind::Eof,
                    Error::ResidualBits { .. } | Error::PayloadUnderread { .. } => Kind::Residual,
                    Error::ArrayCountTooLarge { .. } | Error::NonFiniteFloat { .. } => {
                        Kind::Rejected
                    }
                    _ => Kind::Malformed,
                };
                self.overlay.decoded_err += 1;
                self.overlay
                    .error_report
                    .record(group, name, FieldType::Raw, bits, kind);
                None
            }
        }
    }
}
