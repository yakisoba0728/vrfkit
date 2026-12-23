//! Replay path aliases. One logical path has equivalent spellings: with or
//! without a `Default__` leaf prefix, `/_Core/` under `/Game/Characters/`, and
//! the `_ClassNetCache` suffix. Matching is ordinal and exact.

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
    if let Some(hit) = probe(path) {
        return Some(hit);
    }
    if let Some(hit) = probe_default_object_alias(path, &mut probe) {
        return Some(hit);
    }
    probe_core_alias(path, &mut probe)
}

/// Probe the `Default__` alias without allocating when it is already a slice of
/// `path` or fits in a stack buffer.
fn probe_default_object_alias<T>(
    path: &str,
    probe: &mut impl FnMut(&str) -> Option<T>,
) -> Option<T> {
    if let Some(rest) = path.strip_prefix(DEFAULT_OBJECT_PREFIX) {
        return probe(rest);
    }
    if has_path_separator(path) {
        return None;
    }
    let total = DEFAULT_OBJECT_PREFIX.len() + path.len();
    if total <= 256 {
        let mut buf = [0u8; 256];
        buf[..DEFAULT_OBJECT_PREFIX.len()].copy_from_slice(DEFAULT_OBJECT_PREFIX.as_bytes());
        buf[DEFAULT_OBJECT_PREFIX.len()..total].copy_from_slice(path.as_bytes());
        if let Ok(alias) = core::str::from_utf8(&buf[..total]) {
            return probe(alias);
        }
    }
    let mut prefixed = String::with_capacity(total);
    prefixed.push_str(DEFAULT_OBJECT_PREFIX);
    prefixed.push_str(path);
    probe(&prefixed)
}

/// Probe the `/_Core/` alias without allocating when it fits in a stack buffer.
fn probe_core_alias<T>(path: &str, probe: &mut impl FnMut(&str) -> Option<T>) -> Option<T> {
    if let Some(idx) = path.find(CORE_SEGMENT) {
        let total = path.len() - CORE_SEGMENT.len() + 1;
        if total <= 256 {
            let mut buf = [0u8; 256];
            buf[..idx].copy_from_slice(&path.as_bytes()[..idx]);
            buf[idx] = b'/';
            let tail = &path.as_bytes()[idx + CORE_SEGMENT.len()..];
            buf[idx + 1..total].copy_from_slice(tail);
            if let Ok(alias) = core::str::from_utf8(&buf[..total]) {
                return probe(alias);
            }
        }
        let mut alias = String::with_capacity(total);
        alias.push_str(&path[..idx]);
        alias.push('/');
        alias.push_str(&path[idx + CORE_SEGMENT.len()..]);
        return probe(&alias);
    }
    if let Some(rest) = path.strip_prefix(CHARACTERS_ROOT) {
        let total = CHARACTERS_ROOT.len() + 6 + rest.len();
        if total <= 256 {
            let mut buf = [0u8; 256];
            buf[..CHARACTERS_ROOT.len()].copy_from_slice(CHARACTERS_ROOT.as_bytes());
            buf[CHARACTERS_ROOT.len()..CHARACTERS_ROOT.len() + 6].copy_from_slice(b"_Core/");
            buf[CHARACTERS_ROOT.len() + 6..total].copy_from_slice(rest.as_bytes());
            if let Ok(alias) = core::str::from_utf8(&buf[..total]) {
                return probe(alias);
            }
        }
        let mut alias = String::with_capacity(total);
        alias.push_str(CHARACTERS_ROOT);
        alias.push_str("_Core/");
        alias.push_str(rest);
        return probe(&alias);
    }
    None
}

/// Like [`find_replay_path_key`], but each base key is followed by its
/// `_ClassNetCache` toggle (suffix removed if present, appended if absent).
pub fn find_class_net_cache_key<T>(
    path: &str,
    mut probe: impl FnMut(&str) -> Option<T>,
) -> Option<T> {
    let mut toggled = String::new();
    find_replay_path_key(path, |key| {
        if let Some(hit) = probe(key) {
            return Some(hit);
        }
        match key.strip_suffix(CLASS_NET_CACHE_SUFFIX) {
            // A path that is only the suffix strips to "", which is not a key.
            Some("") => None,
            Some(stripped) => probe(stripped),
            None => {
                let total = key.len() + CLASS_NET_CACHE_SUFFIX.len();
                if total <= 256 {
                    let mut buf = [0u8; 256];
                    buf[..key.len()].copy_from_slice(key.as_bytes());
                    buf[key.len()..total].copy_from_slice(CLASS_NET_CACHE_SUFFIX.as_bytes());
                    if let Ok(joined) = core::str::from_utf8(&buf[..total]) {
                        return probe(joined);
                    }
                }
                toggled.clear();
                toggled.push_str(key);
                toggled.push_str(CLASS_NET_CACHE_SUFFIX);
                probe(&toggled)
            }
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
