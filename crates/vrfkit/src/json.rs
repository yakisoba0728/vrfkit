//! JSON rendering for `inspect --json`, `diag` and `manifest.json`.
//!
//! One escape table, two policies. Both escape `"`, `\` and U+0000..U+001F as
//! RFC 8259 requires; they differ only above U+007E. The manifest passes those
//! characters through into its UTF-8 file (the game-specific blob and player
//! names carry real text). `diag` and `inspect --json` use UTF-16 escapes for
//! non-ASCII console output, including surrogate pairs.

use std::fmt::{self, Display, Write};

use vrf_container::ReplayHeader;

/// Lowercase hex without separators, shared with diagnostic samples.
pub(crate) fn hex_digits(bytes: &[u8]) -> impl Iterator<Item = char> {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes.iter().flat_map(|&byte| {
        [
            char::from(DIGITS[(byte >> 4) as usize]),
            char::from(DIGITS[(byte & 15) as usize]),
        ]
    })
}

/// Write lowercase hex directly into the JSON string.
pub(crate) struct Hex<'a>(pub &'a [u8]);

impl Display for Hex<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_char('"')?;
        for digit in hex_digits(self.0) {
            out.write_char(digit)?;
        }
        out.write_char('"')
    }
}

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

fn finite(value: f32) -> Optional<f32> {
    Optional(value.is_finite().then_some(value))
}

pub(crate) struct Quoted<'a> {
    text: &'a str,
    ascii_only: bool,
}

pub(crate) fn ascii(text: &str) -> Quoted<'_> {
    Quoted {
        text,
        ascii_only: true,
    }
}

#[cfg(feature = "export")]
pub(crate) fn verbatim(text: &str) -> Quoted<'_> {
    Quoted {
        text,
        ascii_only: false,
    }
}

impl Display for Quoted<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_char('"')?;
        let mut start = 0;
        for (index, c) in self.text.char_indices() {
            if c >= ' ' && c != '"' && c != '\\' && (!self.ascii_only || c <= '~') {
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

/// A JSON object written straight into the caller's buffer, one member per
/// line at `level + 1` (two spaces a level); `"key": value`, the separator the
/// integration tests search for. Nothing is rendered into a temporary string
/// and re-copied: a nested object or array writes in place.
pub(crate) struct Object<'a> {
    out: &'a mut String,
    level: usize,
    members: usize,
}

impl<'a> Object<'a> {
    /// Open an object at `level`; [`Self::finish`] closes it.
    pub(crate) fn begin(out: &'a mut String, level: usize) -> Self {
        out.push('{');
        Self {
            out,
            level,
            members: 0,
        }
    }

    /// The separator, indentation and `"key": ` of the next member.
    /// Returns the buffer for writing a custom member value in place.
    pub(crate) fn key(&mut self, key: impl Display) -> &mut String {
        self.out
            .push_str(if self.members == 0 { "\n" } else { ",\n" });
        push_indent(self.out, self.level + 1);
        let _ = write!(self.out, "\"{key}\": ");
        self.members += 1;
        self.out
    }

    /// `value` must already be JSON: numbers and bools print as themselves.
    pub(crate) fn add(&mut self, key: impl Display, value: impl Display) -> &mut Self {
        let _ = write!(self.key(key), "{value}");
        self
    }

    /// The four wire words in order, without imposing a GUID byte order.
    pub(crate) fn guid(&mut self, words: Option<[u32; 4]>) -> &mut Self {
        match words {
            Some([a, b, c, d]) => self.add("guid", format_args!("[{a}, {b}, {c}, {d}]")),
            None => self.add("guid", "null"),
        }
    }

    /// Common build settings in inspect and export order. These outputs
    /// have different escaping policies and historical trailing-byte keys.
    pub(crate) fn build_settings(
        &mut self,
        header: &ReplayHeader,
        quote: fn(&str) -> Quoted<'_>,
        trailing_key: &str,
    ) {
        self.add("ue4_version", header.ue4_version)
            .add("ue5_version", header.ue5_version)
            .add("package_version_license", header.package_version_license)
            .add("flags", header.flags)
            .add("platform", quote(&header.platform))
            .add("build_config", header.build_config)
            .add("build_target_type", header.build_target_type)
            .add(trailing_key, header.trailing_bytes);
        // The wire can contain non-finite floats. JSON represents those as null.
        for (key, value) in [
            ("min_record_hz", header.min_record_hz),
            ("max_record_hz", header.max_record_hz),
            ("frame_limit_in_ms", header.frame_limit_in_ms),
            ("checkpoint_limit_in_ms", header.checkpoint_limit_in_ms),
        ] {
            self.add(key, finite(value));
        }
    }

    pub(crate) fn levels(&mut self, header: &ReplayHeader, quote: fn(&str) -> Quoted<'_>) {
        self.array(
            "level_names_and_times",
            &header.level_names_and_times,
            |out, _, (name, time)| {
                let _ = write!(out, "{{ \"name\": {}, \"time_ms\": {time} }}", quote(name));
            },
        );
    }

    /// A nested object member, filled by `fill`.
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

    /// An array member: `write` renders each item, given the indentation
    /// level its own members would use as an object.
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

/// A JSON array of items rendered by `write`, one per line; `[]` when empty.
/// The array sits at `level`, its items one level in.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_finite_floats_become_null() {
        assert_eq!(finite(30.0).to_string(), "30");
        assert_eq!(finite(-0.5).to_string(), "-0.5");
        for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(finite(v).to_string(), "null");
        }
    }

    fn ascii(s: &str) -> String {
        super::ascii(s).to_string()
    }

    #[test]
    fn the_ascii_policy_escapes_terminators_control_bytes_and_non_ascii() {
        assert_eq!(
            ascii("a\"b\\c\nd\u{1}e<f&>"),
            "\"a\\\"b\\\\c\\nd\\u0001e<f&>\""
        );
        assert_eq!(ascii("x\u{1f600}y"), "\"x\\ud83d\\ude00y\"");
        assert_eq!(ascii("\u{7f}\u{e9}"), "\"\\u007f\\u00e9\"");
    }

    #[test]
    fn hex_formats_lowercase_without_separators() {
        assert_eq!(Hex(&[]).to_string(), "\"\"");
        let all: Vec<u8> = (0..=255).collect();
        let expected: String = all.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(Hex(&all).to_string(), format!("\"{expected}\""));
        assert_eq!(Hex(&[0, 255]).to_string(), "\"00ff\"");
    }

    #[cfg(feature = "export")]
    #[test]
    fn the_verbatim_policy_agrees_with_the_ascii_one_below_del() {
        let verbatim = |s: &str| super::verbatim(s).to_string();
        let every_ascii: String = (0u8..0x7F).map(char::from).collect();
        assert_eq!(verbatim(&every_ascii), ascii(&every_ascii));
        for s in ["\u{7f}", "\u{80}\u{9f}", "\u{d55c}\u{ad6d}", "\u{1f600}"] {
            assert_eq!(verbatim(s), format!("\"{s}\""), "mangled {s:?}");
            assert_ne!(ascii(s), verbatim(s), "{s:?}");
        }
    }

    #[cfg(feature = "export")]
    #[test]
    fn long_plain_runs_escape_only_embedded_specials_under_both_policies() {
        let plain = "abcdefghij".repeat(8);
        let input = format!("{plain}\"\u{1}\u{7f}\u{e9}\u{1f600}{plain}");
        let verbatim = verbatim(&input).to_string();
        assert_eq!(
            verbatim,
            format!("\"{plain}\\\"\\u0001\u{7f}\u{e9}\u{1f600}{plain}\"")
        );
        assert_eq!(
            ascii(&input),
            format!("\"{plain}\\\"\\u0001\\u007f\\u00e9\\ud83d\\ude00{plain}\"")
        );
    }
}
