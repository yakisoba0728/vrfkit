#![forbid(unsafe_code)]

//! Bounded views of file and chunk regions. A failed read never advances.

use crate::Result;

pub struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
    label: &'static str,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8], label: &'static str) -> Self {
        Self {
            bytes,
            offset: 0,
            label,
        }
    }

    pub fn offset(&self) -> usize {
        self.offset
    }

    pub fn left(&self) -> usize {
        self.bytes.len()
    }

    pub fn take(&mut self, size: usize) -> Result<&'a [u8]> {
        let (value, tail) = self.bytes.split_at_checked(size).ok_or_else(|| {
            format!(
                "{}: need {size} bytes at offset {}, only {} left",
                self.label,
                self.offset,
                self.left()
            )
        })?;
        self.offset += size;
        self.bytes = tail;
        Ok(value)
    }

    pub fn skip(&mut self, n: usize) -> Result<()> {
        self.take(n).map(drop)
    }

    pub fn table(&mut self, rows: usize, width: usize) -> Result<&'a [u8]> {
        let size = rows
            .checked_mul(width)
            .ok_or_else(|| format!("{}: table size overflow", self.label))?;
        self.take(size)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("fixed width"))
    }

    pub fn byte(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.array()?))
    }

    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    pub fn count(&mut self, width: usize) -> Result<usize> {
        let n = self.i32()?;
        if n < 0 || n as usize > self.left() / width.max(1) {
            return Err(format!(
                "{}: invalid count {n} at offset {} for {width}-byte records",
                self.label,
                self.offset - 4
            ));
        }
        Ok(n as usize)
    }

    pub fn string(&mut self) -> Result<String> {
        let at = self.offset;
        let n = self.i32()?;
        if n == 0 {
            return Ok(String::new());
        }
        if n == i32::MIN {
            return Err(format!("{}: string length {n} at offset {at}", self.label));
        }
        let width = if n < 0 { 2 } else { 1 };
        let data = self.table(n.unsigned_abs() as usize, width)?;
        let text = data.strip_suffix(&[0, 0][..width]).ok_or_else(|| {
            format!(
                "{}: string at offset {at} is not NUL-terminated",
                self.label
            )
        })?;
        if width == 2 {
            utf16(text)
        } else {
            Ok(narrow(text))
        }
    }
}

fn narrow(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

fn utf16(bytes: &[u8]) -> Result<String> {
    let units = bytes
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]));
    char::decode_utf16(units)
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| "invalid UTF-16 string".into())
}

/// FName batches concatenate their strings without alignment, even for
/// two-byte characters. The high bit of each big-endian length selects UTF-16.
pub fn names(r: &mut Reader<'_>) -> Result<Vec<String>> {
    let count = r.u32()? as usize;
    if count == 0 {
        return Ok(Vec::new());
    }
    let size = r.u32()? as usize;
    let hash_version = r.u64()?;
    if hash_version != 0xc1640000 {
        return Err(format!(
            "name batch: hash version {hash_version:#x}, expected 0xc1640000"
        ));
    }
    r.table(count, 8)?;
    let lengths = r.table(count, 2)?;
    let mut text = Reader::new(r.take(size)?, "name batch strings");
    let mut parsed = Vec::with_capacity(count);
    for length in lengths.chunks_exact(2) {
        let header = u16::from_be_bytes([length[0], length[1]]);
        let n = usize::from(header & 0x7fff);
        parsed.push(if header < 0x8000 {
            narrow(text.take(n)?)
        } else {
            utf16(text.table(n, 2)?)?
        });
    }
    if text.left() != 0 {
        return Err(format!(
            "name batch: {} of {size} string bytes unused",
            text.left()
        ));
    }
    Ok(parsed)
}

#[derive(Clone, Copy, Debug)]
pub struct Name {
    index: usize,
    pub number: u32,
}

impl Name {
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            index: (r.u32()? & 0x3fff_ffff) as usize,
            number: r.u32()?,
        })
    }

    pub fn base(self, table: &[String]) -> Result<&str> {
        table.get(self.index).map(String::as_str).ok_or_else(|| {
            format!(
                "name index {} out of range for a {}-entry name table",
                self.index,
                table.len()
            )
        })
    }

    pub fn render(self, table: &[String]) -> Result<String> {
        Ok(numbered(self.base(table)?, self.number))
    }
}

pub fn numbered(base: &str, number: u32) -> String {
    match number.checked_sub(1) {
        None => base.to_owned(),
        Some(n) => format!("{base}_{n}"),
    }
}
