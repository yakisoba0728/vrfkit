// SPDX-License-Identifier: Apache-2.0
//! Formatting subset adapted from vrfkit/src/json.rs for exact gameplay v1 output.
//! Match its ASCII escapes, including UTF-16 surrogate pairs, and array layout.
use std::fmt::{self, Display, Write};

/// A JSON value ready to print, or a literal null for an absent value.
pub(crate) struct Optional<T>(pub Option<T>);

impl<T: Display> Display for Optional<T> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(value) => value.fmt(out),
            None => out.write_str("null"),
        }
    }
}

pub(crate) struct Quoted<'a> {
    text: &'a str,
}

pub(crate) fn ascii(text: &str) -> Quoted<'_> {
    Quoted { text }
}

impl Display for Quoted<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_char('"')?;
        let mut start = 0;
        for (index, c) in self.text.char_indices() {
            if c >= ' ' && c != '"' && c != '\\' && c <= '~' {
                continue;
            }
            out.write_str(&self.text[start..index])?;
            match c {
                '"' => out.write_str("\\\"")?,
                '\\' => out.write_str("\\\\")?,
                '\n' => out.write_str("\\n")?,
                '\r' => out.write_str("\\r")?,
                '\t' => out.write_str("\\t")?,
                _ => {
                    for unit in c.encode_utf16(&mut [0; 2]) {
                        write!(out, "\\u{unit:04x}")?;
                    }
                }
            }
            start = index + c.len_utf8();
        }
        out.write_str(&self.text[start..])?;
        out.write_char('"')
    }
}

/// Write one member per line, indenting by two spaces per level.
pub(crate) struct Object<'a> {
    out: &'a mut String,
    level: usize,
    members: usize,
}

impl<'a> Object<'a> {
    pub(crate) fn begin(out: &'a mut String, level: usize) -> Self {
        out.push('{');
        Self {
            out,
            level,
            members: 0,
        }
    }

    /// Write an unescaped internal key and return the buffer for its value.
    pub(crate) fn key(&mut self, key: impl Display) -> &mut String {
        self.out
            .push_str(if self.members == 0 { "\n" } else { ",\n" });
        push_indent(self.out, self.level + 1);
        let _ = write!(self.out, "\"{key}\": ");
        self.members += 1;
        self.out
    }

    /// `value` must render valid JSON.
    pub(crate) fn add(&mut self, key: impl Display, value: impl Display) -> &mut Self {
        let _ = write!(self.key(key), "{value}");
        self
    }

    pub(crate) fn object(
        &mut self,
        key: impl Display,
        fill: impl FnOnce(&mut Object<'_>),
    ) -> &mut Self {
        self.key(key);
        let mut inner = Object::begin(self.out, self.level + 1);
        fill(&mut inner);
        inner.finish();
        self
    }

    /// Pass the indentation level of each array item to `write`.
    pub(crate) fn array<T>(
        &mut self,
        key: impl Display,
        items: impl IntoIterator<Item = T>,
        write: impl FnMut(&mut String, usize, T),
    ) -> &mut Self {
        self.key(key);
        write_array(self.out, self.level + 1, items, write);
        self
    }

    pub(crate) fn finish(self) {
        // An empty object keeps the blank line the buffered writer left.
        if self.members == 0 {
            self.out.push('\n');
        }
        self.out.push('\n');
        push_indent(self.out, self.level);
        self.out.push('}');
    }
}

pub(crate) fn push_indent(out: &mut String, level: usize) {
    for _ in 0..level {
        out.push_str("  ");
    }
}

/// Render one item per line, or `[]` when empty.
pub(crate) fn write_array<T>(
    out: &mut String,
    level: usize,
    items: impl IntoIterator<Item = T>,
    mut write: impl FnMut(&mut String, usize, T),
) {
    let mut any = false;
    for item in items {
        out.push_str(if any { ",\n" } else { "[\n" });
        any = true;
        push_indent(out, level + 1);
        write(out, level + 1, item);
    }
    if any {
        out.push('\n');
        push_indent(out, level);
        out.push(']');
    } else {
        out.push_str("[]");
    }
}
