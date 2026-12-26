//! Escape untrusted values at the terminal boundary only. Machine-readable
//! output, file names passed to the OS and stored records keep their values.

use std::borrow::Cow;

/// Keep each value on one line, including when a replay contains escape
/// sequences or Unicode line breaks and bidirectional formatting controls.
/// Quotes, backslashes in Windows paths and ordinary Unicode stay readable.
pub(crate) fn safe(text: &str) -> Cow<'_, str> {
    let control = |ch: char| {
        ch.is_control()
            || matches!(ch,
                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
    };
    if !text.contains(control) {
        return Cow::Borrowed(text);
    }
    let mut result = String::with_capacity(text.len());
    for ch in text.chars() {
        if control(ch) {
            result.extend(ch.escape_debug());
        } else {
            result.push(ch);
        }
    }
    Cow::Owned(result)
}

/// Keep the command's exit status when stderr is closed or full. Writes
/// to stdout carry the actual command result and must propagate I/O errors.
macro_rules! status {
    ($($line:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($line)*);
    }};
}

pub(crate) use status;
