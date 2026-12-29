#![forbid(unsafe_code)]

//! Recursive FText histories. Text validation, table-key extraction and
//! lossless tree capture share the same cursor and resource budgets.

use std::fmt::{self, Display};
use vrf_base::{
    Cursor, Fault,
    json::{Optional, finite64, verbatim},
};

const STRING_CAP: i64 = 65536;
const DEPTH: u16 = 16;
const NODES: u16 = 256;
const ARGUMENTS: i32 = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FTextTree {
    Empty {
        flags: u32,
    },
    StringTable {
        flags: u32,
        table: FTextName,
        key: String,
    },
    Format {
        flags: u32,
        source: Box<Self>,
        arguments: Vec<FTextArgument>,
    },
    AsNumber {
        flags: u32,
        source_bits: u64,
        format: Option<FTextNumberFormat>,
        culture: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FTextName {
    pub name: String,
    pub number: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FTextArgument {
    pub name: String,
    pub tag: u8,
    pub value: FTextArgumentValue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FTextArgumentValue {
    U64Bits(u64),
    Text(Box<FTextTree>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FTextNumberFormat {
    pub always_sign: bool,
    pub use_grouping: bool,
    pub rounding_mode: i8,
    pub minimum_integral_digits: i32,
    pub maximum_integral_digits: i32,
    pub minimum_fractional_digits: i32,
    pub maximum_fractional_digits: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FTextTreeError {
    #[error(transparent)]
    BitIo(#[from] Fault),
    #[error("unsupported FText history discriminator {discriminator}")]
    UnsupportedHistory { discriminator: u8 },
    #[error("unsupported FText name form")]
    UnsupportedNameForm,
    #[error("FText FName suffix must be nonnegative, got {number}")]
    NegativeNameSuffix { number: i32 },
    #[error("FText format argument count must be in 0..={max}, got {actual}")]
    InvalidArgumentCount { max: i32, actual: i32 },
    #[error("unsupported FText format argument tag {tag}")]
    UnsupportedArgumentTag { tag: u8 },
    #[error("empty FText history must have zero flags and zero length")]
    InvalidEmptyForm,
    #[error("FText string exceeds {max_bytes} byte cap: {bytes} bytes")]
    StringTooLong { bytes: u64, max_bytes: u64 },
    #[error("FText string is missing its NUL terminator")]
    MissingStringTerminator,
    #[error("FText nesting exceeds depth limit {limit}")]
    DepthLimit { limit: u16 },
    #[error("FText node count exceeds limit {limit}")]
    NodeLimit { limit: u16 },
    #[error("FText payload has {remaining} unconsumed bits")]
    TrailingBits { remaining: u64 },
    #[error("FText archive bool must be 0 or 1, got {value}")]
    InvalidBool { value: u32 },
    #[error("FText number is not finite")]
    NonFiniteNumber,
}

use FTextTreeError as Error;

pub fn decode_ftext_tree(data: &[u8], bit_count: u32) -> Result<FTextTree, Error> {
    let mut input = Cursor::with_bit_len(data, bit_count.into())?;
    let tree = read_tree(&mut input)?;
    if input.at_end() {
        Ok(tree)
    } else {
        Err(Error::TrailingBits {
            remaining: input.remaining(),
        })
    }
}

pub(crate) fn read_tree(input: &mut Cursor<'_>) -> Result<FTextTree, Error> {
    let mut reader = Reader { input, left: NODES };
    let (_, tree) = reader.node::<true>(0, None)?;
    Ok(tree.expect("retained tree"))
}

/// Only a top-level table key is returned. All other forms must finish
/// parsing, even when the chosen overlay expects a table.
pub(crate) fn validate(input: &mut Cursor<'_>, key: Option<&mut String>) -> Result<u8, Error> {
    let mut reader = Reader { input, left: NODES };
    Ok(reader.node::<false>(0, key)?.0)
}

struct Reader<'a, 'b> {
    input: &'a mut Cursor<'b>,
    left: u16,
}

impl Reader<'_, '_> {
    fn charge(&mut self) -> Result<(), Error> {
        self.left = self
            .left
            .checked_sub(1)
            .ok_or(Error::NodeLimit { limit: NODES })?;
        Ok(())
    }

    fn node<const TREE: bool>(
        &mut self,
        depth: u16,
        key_out: Option<&mut String>,
    ) -> Result<(u8, Option<FTextTree>), Error> {
        if depth == DEPTH {
            return Err(Error::DepthLimit { limit: DEPTH });
        }
        self.charge()?;
        let flags = self.input.read_u32()?;
        let history = self.input.read_u8()?;
        let tree = match history {
            255 => {
                if flags != 0 || self.input.read_i32()? != 0 {
                    return Err(Error::InvalidEmptyForm);
                }
                TREE.then_some(FTextTree::Empty { flags })
            }
            11 => {
                if self.input.read_bit()? {
                    return Err(Error::UnsupportedNameForm);
                }
                let name = self.string(TREE)?;
                let number = self.input.read_i32()?;
                if number < 0 {
                    return Err(Error::NegativeNameSuffix { number });
                }
                let key = self.string(TREE || key_out.is_some())?;
                if let Some(dst) = key_out {
                    *dst = key;
                    None
                } else {
                    TREE.then_some(FTextTree::StringTable {
                        flags,
                        table: FTextName { name, number },
                        key,
                    })
                }
            }
            4 => {
                let tag = self.input.read_u8()?;
                if tag != 3 {
                    return Err(Error::UnsupportedArgumentTag { tag });
                }
                let source_bits = self.input.read_u64()?;
                if !f64::from_bits(source_bits).is_finite() {
                    return Err(Error::NonFiniteNumber);
                }
                let format = self.boolean()?.then(|| self.options()).transpose()?;
                let culture = self.string(TREE)?;
                TREE.then_some(FTextTree::AsNumber {
                    flags,
                    source_bits,
                    format,
                    culture,
                })
            }
            3 => {
                let (_, source) = self.node::<TREE>(depth + 1, None)?;
                let actual = self.input.read_i32()?;
                if !(0..=ARGUMENTS).contains(&actual) {
                    return Err(Error::InvalidArgumentCount {
                        actual,
                        max: ARGUMENTS,
                    });
                }
                let mut arguments = Vec::with_capacity(if TREE { actual as usize } else { 0 });
                for _ in 0..actual {
                    self.charge()?;
                    let name = self.string(TREE)?;
                    let tag = self.input.read_u8()?;
                    let value = match tag {
                        0 => TREE.then_some(FTextArgumentValue::U64Bits(self.input.read_u64()?)),
                        4 => self
                            .node::<TREE>(depth + 1, None)?
                            .1
                            .map(|t| FTextArgumentValue::Text(Box::new(t))),
                        _ => return Err(Error::UnsupportedArgumentTag { tag }),
                    };
                    if let Some(value) = value {
                        arguments.push(FTextArgument { name, tag, value });
                    }
                }
                source.map(|t| FTextTree::Format {
                    flags,
                    source: Box::new(t),
                    arguments,
                })
            }
            discriminator => return Err(Error::UnsupportedHistory { discriminator }),
        };
        Ok((history, tree))
    }

    fn boolean(&mut self) -> Result<bool, Error> {
        match self.input.read_u32()? {
            0 => Ok(false),
            1 => Ok(true),
            value => Err(Error::InvalidBool { value }),
        }
    }

    fn options(&mut self) -> Result<FTextNumberFormat, Error> {
        Ok(FTextNumberFormat {
            always_sign: self.boolean()?,
            use_grouping: self.boolean()?,
            rounding_mode: self.input.read_u8()? as i8,
            minimum_integral_digits: self.input.read_i32()?,
            maximum_integral_digits: self.input.read_i32()?,
            minimum_fractional_digits: self.input.read_i32()?,
            maximum_fractional_digits: self.input.read_i32()?,
        })
    }

    fn string(&mut self, keep: bool) -> Result<String, Error> {
        let mut start = self.input.clone();
        let text = if keep {
            self.input.read_terminated_fstring(STRING_CAP)
        } else {
            self.input
                .validate_terminated_fstring(STRING_CAP)
                .map(|()| String::new())
        };
        let err = match text {
            Ok(s) => return Ok(s),
            Err(e) => e,
        };
        match err {
            Fault::InvalidLength { length, .. } => {
                let bytes = length.unsigned_abs() * if length < 0 { 2 } else { 1 };
                if bytes > STRING_CAP as u64 {
                    return Err(Error::StringTooLong {
                        bytes,
                        max_bytes: STRING_CAP as u64,
                    });
                }
            }
            Fault::InvalidString { .. } => {
                let length = start.read_i32()?;
                let bits = if length < 0 { 16 } else { 8 };
                if length != 0 {
                    start.skip_bits(u64::from(length.unsigned_abs() - 1) * u64::from(bits))?;
                    if start.read_bits(bits)? != 0 {
                        return Err(Error::MissingStringTerminator);
                    }
                }
            }
            _ => (),
        }
        Err(err.into())
    }
}

impl FTextTree {
    #[must_use]
    pub fn to_json(&self) -> String {
        use fmt::Write;
        let mut result = String::with_capacity(match self {
            Self::Empty { .. } => 48,
            Self::StringTable { table, key, .. } => 96 + table.name.len() + key.len(),
            Self::Format { .. } => 192,
            Self::AsNumber {
                format, culture, ..
            } => culture.len() + if format.is_some() { 320 } else { 128 },
        });
        write!(result, "{self}").expect("string output");
        result
    }
}

impl Display for FTextNumberFormat {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            r#"{{"always_sign":{},"use_grouping":{},"rounding_mode":{},"minimum_integral_digits":{},"maximum_integral_digits":{},"minimum_fractional_digits":{},"maximum_fractional_digits":{}}}"#,
            self.always_sign,
            self.use_grouping,
            self.rounding_mode,
            self.minimum_integral_digits,
            self.maximum_integral_digits,
            self.minimum_fractional_digits,
            self.maximum_fractional_digits
        )
    }
}

impl Display for FTextTree {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty { flags } => {
                write!(out, r#"{{"flags":{flags},"history":255,"kind":"empty"}}"#)
            }
            Self::StringTable { flags, table, key } => write!(
                out,
                r#"{{"flags":{flags},"history":11,"kind":"string_table","table":{{"name":{},"number":{}}},"key":{}}}"#,
                verbatim(&table.name),
                table.number,
                verbatim(key)
            ),
            Self::AsNumber {
                flags,
                source_bits,
                format,
                culture,
            } => write!(
                out,
                r#"{{"flags":{flags},"history":4,"kind":"as_number","source":{{"tag":3,"double":{}}},"format":{},"culture":{}}}"#,
                finite64(f64::from_bits(*source_bits)),
                Optional(*format),
                verbatim(culture)
            ),
            Self::Format {
                flags,
                source,
                arguments,
            } => {
                write!(
                    out,
                    r#"{{"flags":{flags},"history":3,"kind":"format","source":{source},"arguments":["#
                )?;
                for (i, arg) in arguments.iter().enumerate() {
                    if i != 0 {
                        out.write_str(",")?;
                    }
                    write!(
                        out,
                        r#"{{"name":{},"tag":{},"value":"#,
                        verbatim(&arg.name),
                        arg.tag
                    )?;
                    match &arg.value {
                        FTextArgumentValue::U64Bits(v) => write!(out, r#"{{"bits_u64":"{v}"}}"#)?,
                        FTextArgumentValue::Text(t) => t.fmt(out)?,
                    }
                    out.write_str("}")?;
                }
                out.write_str("]}")
            }
        }
    }
}
