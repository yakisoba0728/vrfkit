//! Replay path aliases. One logical path has equivalent spellings: with or
//! without a `Default__` leaf prefix and the `_ClassNetCache` suffix, and with
//! `/_Core/` removed from any path but inserted only under
//! `/Game/Characters/`. Matching is ordinal and exact.

/// Marks an export group as an RPC (ClassNetCache) group. The Python adapter
/// under `tools/` keeps a copy that `crates/vrfkit/tests/adapter_contract.rs` pins.
pub const CLASS_NET_CACHE_SUFFIX: &str = "_ClassNetCache";
const CORE_SEGMENT: &str = "/_Core/";
const CHARACTERS_ROOT: &str = "/Game/Characters/";
const DEFAULT_OBJECT_PREFIX: &str = "Default__";

/// Visit every lookup key for an export-group path: `path` itself, then its
/// `Default__` and `/_Core/` aliases; the order decides which spelling wins
/// (a visitor: docs/PERFORMANCE_NOTES.md#path-alias-enumeration).
pub fn for_each_replay_path_key(path: &str, mut visit: impl FnMut(&str)) {
    find_replay_path_key::<()>(path, |key| {
        visit(key);
        None
    });
}

/// [`for_each_replay_path_key`] until `probe` accepts a key, returning what it
/// gave back; aliases past the hit are never built.
pub fn find_replay_path_key<T>(path: &str, mut probe: impl FnMut(&str) -> Option<T>) -> Option<T> {
    probe(path)
        .or_else(|| match default_alias(path)? {
            ("", rest) => probe(rest),
            (left, right) => probe_joined(left, right, &mut probe),
        })
        .or_else(|| {
            let (left, right) = core_alias(path)?;
            probe_joined(left, right, &mut probe)
        })
}

/// Like [`find_replay_path_key`], but each base key is followed by its
/// `_ClassNetCache` toggle (suffix removed if present, appended if absent).
pub fn find_class_net_cache_key<T>(
    path: &str,
    mut probe: impl FnMut(&str) -> Option<T>,
) -> Option<T> {
    find_replay_path_key(path, |key| {
        if let Some(hit) = probe(key) {
            return Some(hit);
        }
        match key.strip_suffix(CLASS_NET_CACHE_SUFFIX) {
            // A path that is only the suffix strips to "", which is not a key.
            Some("") => None,
            Some(stripped) => probe(stripped),
            None => probe_joined(key, CLASS_NET_CACHE_SUFFIX, &mut probe),
        }
    })
}

/// Whether a name is a qualified path rather than a bare leaf: one byte pass
/// (`unique_leaf_match` alone makes 174,485 calls on the reference replay), safe
/// because UTF-8 never encodes an ASCII byte inside a multi-byte sequence.
#[inline]
pub fn has_path_separator(name: &str) -> bool {
    name.bytes().any(|b| matches!(b, b'/' | b'.' | b':'))
}

/// The probe borrows an alias for just one call. Most paths fit on
/// the stack, and UTF-8 remains valid at a string boundary.
fn probe_joined<T>(
    first: &str,
    second: &str,
    probe: &mut impl FnMut(&str) -> Option<T>,
) -> Option<T> {
    with_joined(&mut [0; 256], first, second, probe)
}

/// Reuse the caller's stack space across successive suffix probes. A long
/// replay path takes the same lookup on a temporary owned string.
#[inline(always)]
pub(crate) fn with_joined<R>(
    buf: &mut [u8],
    first: &str,
    second: &str,
    probe: impl FnOnce(&str) -> R,
) -> R {
    let len = first.len() + second.len();
    if let Some(joined) = buf.get_mut(..len) {
        let (left, right) = joined.split_at_mut(first.len());
        left.copy_from_slice(first.as_bytes());
        right.copy_from_slice(second.as_bytes());
        if let Ok(key) = core::str::from_utf8(joined) {
            return probe(key);
        }
    }
    let mut alias = String::with_capacity(len);
    alias.push_str(first);
    alias.push_str(second);
    probe(&alias)
}

/// Exact lengths of all registered lookup keys, without materializing aliases.
pub(crate) fn key_bytes(path: &str) -> Option<usize> {
    let mut bytes = path.len();
    for (left, right) in [default_alias(path), core_alias(path)]
        .into_iter()
        .flatten()
    {
        bytes = bytes.checked_add(left.len() + right.len())?;
    }
    Some(bytes)
}

/// Toggle the `Default__` prefix. Stripping it borrows the original suffix.
fn default_alias(path: &str) -> Option<(&str, &str)> {
    if let Some(rest) = path.strip_prefix(DEFAULT_OBJECT_PREFIX) {
        return Some(("", rest));
    }
    (!has_path_separator(path)).then_some((DEFAULT_OBJECT_PREFIX, path))
}

// Look for the C two bytes into /_Core/. Confirm the entire segment on
// bytes before slicing the string, since a candidate could fall inside a
// multibyte character. The 29-build sample had at most ten Cs per path.
// Switch to ordinary substring search on unusually repetitive input.
fn core_segment(path: &str) -> Option<usize> {
    const MAX_CANDIDATES: usize = 12;
    for (n, (i, _)) in path.match_indices('C').enumerate() {
        if n == MAX_CANDIDATES {
            return path.find(CORE_SEGMENT);
        }
        if let Some(start) = i.checked_sub(2) {
            if path.as_bytes()[start..].starts_with(CORE_SEGMENT.as_bytes()) {
                return Some(start);
            }
        }
    }
    None
}

/// Replace the first `/_Core/` with `/`, or insert `_Core/` after
/// `/Game/Characters/`.
fn core_alias(path: &str) -> Option<(&str, &str)> {
    if let Some(idx) = core_segment(path) {
        return Some((&path[..=idx], &path[idx + CORE_SEGMENT.len()..]));
    }
    Some((
        "/Game/Characters/_Core/",
        path.strip_prefix(CHARACTERS_ROOT)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the visitor emits, in order: the order is the contract.
    fn replay_keys(path: &str) -> Vec<String> {
        let mut out = Vec::new();
        for_each_replay_path_key(path, |k| out.push(k.to_owned()));
        out
    }

    /// The same for the ClassNetCache generator, via a probe that never accepts.
    fn cnc_keys(path: &str) -> Vec<String> {
        let mut out = Vec::new();
        let hit: Option<()> = find_class_net_cache_key(path, |k| {
            out.push(k.to_owned());
            None
        });
        assert!(hit.is_none());
        out
    }

    #[test]
    fn lengths_and_order_match_independent_spelling_rules() {
        let prefixes = [
            "",
            "/",
            "Default__",
            CHARACTERS_ROOT,
            "a.\u{e9}",
            "\u{1f41d}",
        ];
        let suffixes = [
            "",
            "C",
            "lass_C",
            "._Core/",
            "/_Core",
            "/_Core/",
            "/_Core/_Core/",
            "/_Core/\u{e9}/_Core/",
            "_Core/Type",
            "/_core/",
            "C/_Core/Type",
        ];
        for prefix in prefixes {
            for count in [0, 1, 2, 10, 11, 12, 13, 14, 255, 256, 257, 1024] {
                for suffix in suffixes {
                    let path = format!("{prefix}{}{suffix}", "C".repeat(count));
                    let mut expected = vec![path.clone()];
                    if let Some(rest) = path.strip_prefix("Default__") {
                        expected.push(rest.to_owned());
                    } else if !path.contains(['/', '.', ':']) {
                        expected.push(format!("Default__{path}"));
                    }
                    if let Some((left, right)) = path.split_once("/_Core/") {
                        expected.push(format!("{left}/{right}"));
                    } else if let Some(rest) = path.strip_prefix("/Game/Characters/") {
                        expected.push(format!("/Game/Characters/_Core/{rest}"));
                    }
                    assert_eq!(replay_keys(&path), expected);
                    assert_eq!(
                        key_bytes(&path),
                        Some(expected.iter().map(String::len).sum())
                    );
                }
            }
        }
    }

    #[test]
    fn joined_aliases_preserve_multibyte_names_across_the_stack_limit() {
        for length in 220..=258 {
            let name = format!("{}\u{e9}", "x".repeat(length));
            let prefixed = format!("Default__{name}");
            assert_eq!(
                cnc_keys(&name),
                [
                    name.clone(),
                    format!("{name}_ClassNetCache"),
                    prefixed.clone(),
                    format!("{prefixed}_ClassNetCache"),
                ]
            );
            assert_eq!(replay_keys(&prefixed), [prefixed, name.clone()]);
            let base = format!("/Game/Characters/{name}");
            let core = format!("/Game/Characters/_Core/{name}");
            assert_eq!(replay_keys(&base), [base.clone(), core.clone()]);
            assert_eq!(replay_keys(&core), [core, base]);
            let nested = format!("{name}/_Core/A/_Core/B");
            assert_eq!(replay_keys(&nested), [nested, format!("{name}/A/_Core/B")]);
        }
    }

    #[test]
    fn the_original_path_is_always_the_first_key() {
        assert_eq!(replay_keys("/Game/Test.Test_C"), ["/Game/Test.Test_C"]);
    }

    #[test]
    fn default_prefix_stripped() {
        assert_eq!(
            replay_keys("Default__Test_C"),
            ["Default__Test_C", "Test_C"]
        );
    }

    #[test]
    fn bare_leaf_gains_default_prefix() {
        assert_eq!(replay_keys("Test_C"), ["Test_C", "Default__Test_C"]);
    }

    #[test]
    fn core_segment_removed() {
        assert_eq!(
            replay_keys("/Game/Characters/_Core/Jett/Jett_C"),
            [
                "/Game/Characters/_Core/Jett/Jett_C",
                "/Game/Characters/Jett/Jett_C"
            ]
        );
    }

    #[test]
    fn characters_root_gains_core() {
        assert_eq!(
            replay_keys("/Game/Characters/Jett/Jett_C"),
            [
                "/Game/Characters/Jett/Jett_C",
                "/Game/Characters/_Core/Jett/Jett_C"
            ]
        );
    }

    #[test]
    fn class_net_cache_suffix_toggled_after_each_base_key() {
        // A bare leaf also has the Default__ alias; each base key precedes its toggle.
        assert_eq!(
            cnc_keys("Test_ClassNetCache"),
            [
                "Test_ClassNetCache",
                "Test",
                "Default__Test_ClassNetCache",
                "Default__Test"
            ]
        );
        assert_eq!(
            cnc_keys("Test"),
            [
                "Test",
                "Test_ClassNetCache",
                "Default__Test",
                "Default__Test_ClassNetCache"
            ]
        );
    }

    /// `_ClassNetCache` alone strips to "", which is not a key; its
    /// `Default__` alias still strips to something real.
    #[test]
    fn a_path_that_is_only_the_suffix_yields_no_stripped_key() {
        assert_eq!(
            cnc_keys("_ClassNetCache"),
            ["_ClassNetCache", "Default___ClassNetCache", "Default__"]
        );
    }

    /// The `/_Core/` alias is a base key too, followed by its own toggle.
    #[test]
    fn class_net_cache_suffix_toggled_after_the_core_alias() {
        assert_eq!(
            cnc_keys("/Game/Characters/_Core/Jett/Jett_C_ClassNetCache"),
            [
                "/Game/Characters/_Core/Jett/Jett_C_ClassNetCache",
                "/Game/Characters/_Core/Jett/Jett_C",
                "/Game/Characters/Jett/Jett_C_ClassNetCache",
                "/Game/Characters/Jett/Jett_C"
            ]
        );
    }

    /// Only a path starting with `Default__` and holding `/_Core/` has both
    /// aliases, so only it shows their order: `Default__` first, then
    /// `/_Core/`, and where both spellings are keys the `Default__` one wins.
    #[test]
    fn the_default_alias_is_tried_before_the_core_alias() {
        let path = "Default__/Game/Characters/_Core/Jett/Jett_C";
        let default_alias = "/Game/Characters/_Core/Jett/Jett_C";
        let core_alias = "Default__/Game/Characters/Jett/Jett_C";
        assert_eq!(replay_keys(path), [path, default_alias, core_alias]);
        let hit = find_replay_path_key(path, |key| {
            [default_alias, core_alias]
                .contains(&key)
                .then(|| key.to_owned())
        });
        assert_eq!(hit.as_deref(), Some(default_alias));
    }

    #[test]
    fn no_alias_for_qualified_path_without_core() {
        assert_eq!(
            replay_keys("/Game/Abilities/Grenade.Grenade_C"),
            ["/Game/Abilities/Grenade.Grenade_C"]
        );
    }

    /// A probe that accepts early stops the walk before any alias is built.
    #[test]
    fn find_short_circuits_on_the_first_acceptance() {
        let mut seen = Vec::new();
        let hit = find_replay_path_key("Test_C", |k| {
            seen.push(k.to_owned());
            Some(k.len())
        });
        assert_eq!(hit, Some("Test_C".len()));
        assert_eq!(seen, ["Test_C"], "the Default__ alias must not be built");
    }
}
