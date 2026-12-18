//! JSON string escaping shared by the two hand-rolled writers: `diag`'s
//! report and `manifest.json`.
//!
//! One escape table, two policies. Both escape `"`, `\` and U+0000..U+001F as
//! RFC 8259 requires; they differ only above U+007E. The manifest passes those
//! characters through into its UTF-8 file (the game-specific blob and player
//! names carry real text). `diag` prints to a Windows console that truncates
//! at non-ASCII bytes, so it emits UTF-16 `\u` escapes, surrogate pairs
//! included.

use std::fmt::Write;

/// Append `s` as a quoted JSON string with every character outside printable
/// ASCII written as UTF-16 JSON escapes.
pub(crate) fn push_json_string_ascii(out: &mut String, s: &str) {
    push_escaped(out, s, true);
}

/// Append `s` as a quoted JSON string, escaping only what RFC 8259 requires:
/// everything else passes through verbatim. That holds for the UTF-16
/// game-specific blob too: `BitReader::read_fstring` decodes with the strict
/// `String::from_utf16`, so no unpaired surrogate reaches this function.
#[cfg(feature = "export")]
pub(crate) fn push_json_string(out: &mut String, s: &str) {
    push_escaped(out, s, false);
}

fn push_escaped(out: &mut String, s: &str, ascii_only: bool) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c if ascii_only && (c as u32) > 0x7E => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ascii(s: &str) -> String {
        let mut out = String::new();
        push_json_string_ascii(&mut out, s);
        out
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

    #[cfg(feature = "export")]
    #[test]
    fn the_verbatim_policy_agrees_with_the_ascii_one_below_del() {
        let verbatim = |s: &str| {
            let mut out = String::new();
            push_json_string(&mut out, s);
            out
        };
        let every_ascii: String = (0u8..0x7F).map(char::from).collect();
        assert_eq!(verbatim(&every_ascii), ascii(&every_ascii));
        for s in ["\u{7f}", "\u{80}\u{9f}", "\u{d55c}\u{ad6d}", "\u{1f600}"] {
            assert_eq!(verbatim(s), format!("\"{s}\""), "mangled {s:?}");
            assert_ne!(ascii(s), verbatim(s), "{s:?}");
        }
    }
}
