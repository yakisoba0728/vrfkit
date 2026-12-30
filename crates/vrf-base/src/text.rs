#![forbid(unsafe_code)]

//! Length-prefixed Unreal strings. Framing is shared by the allocating
//! readers and the allocation-free validators.

use crate::{BitSpan, Cursor, Fault};
use std::borrow::Cow;

struct Text<'a> {
    body: BitSpan<'a>,
    wide: bool,
    position: u64,
}

impl<'a> Cursor<'a> {
    /// Positive lengths count UTF-8 bytes, negative lengths UTF-16LE units.
    /// Remove one optional final NUL. Embedded NULs remain part of the string.
    pub fn read_fstring(&mut self, max_bytes: i64) -> Result<String, Fault> {
        self.read_fstring_cow(max_bytes).map(Cow::into_owned)
    }

    /// As [Self::read_fstring], borrowing byte-aligned UTF-8 from the input.
    /// Wide strings and unaligned bytes require owned storage.
    pub fn read_fstring_cow(&mut self, max_bytes: i64) -> Result<Cow<'a, str>, Fault> {
        self.text(max_bytes, false)?.decode()
    }

    /// Like [Self::read_fstring], requiring the last unit of any nonempty
    /// body to be NUL. An empty declaration is always a valid empty string.
    pub fn read_terminated_fstring(&mut self, max_bytes: i64) -> Result<String, Fault> {
        self.text(max_bytes, true)?.decode().map(Cow::into_owned)
    }

    pub fn validate_fstring(&mut self, max_bytes: i64) -> Result<(), Fault> {
        self.text(max_bytes, false)?.validate()
    }

    pub fn validate_terminated_fstring(&mut self, max_bytes: i64) -> Result<(), Fault> {
        self.text(max_bytes, true)?.validate()
    }

    fn text(&mut self, cap: i64, terminated: bool) -> Result<Text<'a>, Fault> {
        let position = self.bit_pos();
        let length = i64::from(self.read_i32()?);
        let wide = length < 0;
        // Widen before negation so the i32 minimum has a well-defined size.
        let bytes = if wide { -2 * length } else { length };
        let bits = bytes as u64 * 8;
        if bytes > cap || bits > self.remaining() {
            return Err(Fault::InvalidLength { position, length });
        }

        // Take the whole body before decoding. Invalid encodings and missing
        // terminators consume the same number of bits as valid text.
        let mut body = self.take(bits)?;
        if bits != 0 {
            let width = if wide { 16 } else { 8 };
            let suffix = BitSpan {
                start: body.end - width,
                ..body
            };
            if suffix.cursor().read_bits(width as u32)? == 0 {
                body.end -= width;
            } else if terminated {
                return Err(Fault::InvalidString { position });
            }
        }
        Ok(Text {
            body,
            wide,
            position,
        })
    }
}

impl<'a> Text<'a> {
    fn invalid(&self) -> Fault {
        Fault::InvalidString {
            position: self.position,
        }
    }

    fn decode(self) -> Result<Cow<'a, str>, Fault> {
        if self.wide {
            let mut s = String::with_capacity(self.body.byte_len() / 2);
            self.visit_wide(|ch| s.push(ch))?;
            return Ok(Cow::Owned(s));
        }
        if let Some(bytes) = self.body.as_bytes() {
            std::str::from_utf8(bytes)
                .map(Cow::Borrowed)
                .map_err(|_| self.invalid())
        } else {
            String::from_utf8(self.body.to_vec())
                .map(Cow::Owned)
                .map_err(|_| self.invalid())
        }
    }

    fn visit_wide(&self, mut emit: impl FnMut(char)) -> Result<(), Fault> {
        if let Some(bytes) = self.body.as_bytes() {
            let units = bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
            for ch in char::decode_utf16(units) {
                emit(ch.map_err(|_| self.invalid())?);
            }
        } else {
            let mut reader = self.body.cursor();
            let units = std::iter::from_fn(|| reader.read_u16().ok());
            for ch in char::decode_utf16(units) {
                emit(ch.map_err(|_| self.invalid())?);
            }
        }
        Ok(())
    }

    fn validate(self) -> Result<(), Fault> {
        if self.wide {
            return self.visit_wide(|_| {});
        }
        if let Some(bytes) = self.body.as_bytes() {
            return std::str::from_utf8(bytes)
                .map(|_| ())
                .map_err(|_| self.invalid());
        }

        // Preserve a split multibyte sequence across scratch-buffer reads.
        let mut cursor = self.body.cursor();
        let mut buf = [0; 256];
        let mut pending = 0;
        while !cursor.at_end() {
            let n = ((cursor.remaining() / 8) as usize).min(buf.len() - pending);
            let end = pending + n;
            cursor.read_into(&mut buf[pending..end])?;
            pending = match std::str::from_utf8(&buf[..end]) {
                Ok(_) => 0,
                Err(e) if e.error_len().is_none() && !cursor.at_end() => {
                    buf.copy_within(e.valid_up_to()..end, 0);
                    end - e.valid_up_to()
                }
                Err(_) => return Err(self.invalid()),
            };
        }
        Ok(())
    }
}
