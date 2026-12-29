#![forbid(unsafe_code)]

//! Case-sensitive path spellings. Object lookups can try equivalent keys.
//! Packet declarations require the canonical spelling.

pub const CLASS_NET_CACHE_SUFFIX: &str = "_ClassNetCache";
const DEFAULT: &str = "Default__";

#[inline]
#[must_use]
pub fn has_path_separator(name: &str) -> bool {
    name.as_bytes()
        .iter()
        .any(|b| matches!(b, b'/' | b'.' | b':'))
}

/// Join only for the duration of a lookup. Most aliases fit the local
/// buffer. A larger key gets temporary storage with no retained capacity.
pub(crate) fn with_key<T>(parts: [&str; 3], probe: impl FnOnce(&str) -> T) -> T {
    if parts[1].is_empty() && parts[2].is_empty() {
        return probe(parts[0]);
    }
    let size = parts.iter().map(|s| s.len()).sum::<usize>();
    if size > 256 {
        return probe(&parts.concat());
    }
    let mut storage = [0; 256];
    let mut offset = 0;
    for part in parts {
        let next = offset + part.len();
        storage[offset..next].copy_from_slice(part.as_bytes());
        offset = next;
    }
    let key = std::str::from_utf8(&storage[..size]).expect("joined UTF-8 slices");
    probe(key)
}

fn default_key(path: &str) -> Option<[&str; 3]> {
    if let Some(unprefixed) = path.strip_prefix(DEFAULT) {
        return Some([unprefixed, "", ""]);
    }
    (!has_path_separator(path)).then_some([DEFAULT, path, ""])
}

fn core_key(path: &str) -> Option<[&str; 3]> {
    if let Some((prefix, tail)) = path.split_once("/_Core/") {
        return Some([prefix, "/", tail]);
    }
    let relative = path.strip_prefix("/Game/Characters/")?;
    Some(["/Game/Characters/_Core/", relative, ""])
}

/// Probe the literal, then its default-object spelling, then its core alias.
/// Each alias is formed from the original. Stop at the first hit.
pub fn find_replay_path_key<T>(path: &str, mut probe: impl FnMut(&str) -> Option<T>) -> Option<T> {
    probe(path)
        .or_else(|| with_key(default_key(path)?, &mut probe))
        .or_else(|| with_key(core_key(path)?, &mut probe))
}

/// Enumerate every key registration installs, in lookup order.
pub fn for_each_replay_path_key(path: &str, mut visit: impl FnMut(&str)) {
    find_replay_path_key(path, |key| {
        visit(key);
        None::<()>
    });
}

/// For RPC lookup, try each spelling followed immediately by its suffix
/// toggle. Registration never installs the toggle as an alias.
pub fn find_class_net_cache_key<T>(
    path: &str,
    mut probe: impl FnMut(&str) -> Option<T>,
) -> Option<T> {
    find_replay_path_key(path, |key| {
        probe(key).or_else(|| match key.strip_suffix(CLASS_NET_CACHE_SUFFIX) {
            Some("") => None,
            Some(base) => probe(base),
            None => with_key([key, CLASS_NET_CACHE_SUFFIX, ""], &mut probe),
        })
    })
}

/// Components of the combined actor-class candidate. An archetype's
/// `Default__` prefix belongs to the object alone. A package qualified
/// with the class already can be borrowed intact.
#[must_use]
pub fn combined_candidate<'a>(
    package_path: Option<&'a str>,
    archetype_path: Option<&'a str>,
) -> Option<[&'a str; 3]> {
    let package = package_path?;
    let leaf = archetype_path?.rsplit(['/', '.', ':']).next()?;
    let class = leaf.strip_prefix(DEFAULT).unwrap_or(leaf);
    if package.is_empty() || class.is_empty() {
        return None;
    }
    if package
        .strip_suffix(class)
        .is_some_and(|s| s.ends_with(['.', ':']))
    {
        Some([package, "", ""])
    } else {
        Some([package, ".", class])
    }
}

/// The lookup index accepts only the component after the last dot.
/// Separators have a wider meaning in the object paths above.
pub(crate) fn group_leaf(path: &str) -> Option<&str> {
    let (_, leaf) = path.rsplit_once('.')?;
    (!leaf.is_empty()).then_some(leaf)
}

/// The retained spelling, its literal key, its leaf and all aliases. Charge
/// each claimant independently even when two groups share one alias.
pub(crate) fn path_charge(path: &str) -> Option<usize> {
    let primary = path
        .len()
        .checked_mul(2)?
        .checked_add(group_leaf(path).map_or(0, str::len))?;
    [default_key(path), core_key(path)]
        .into_iter()
        .flatten()
        .flatten()
        .try_fold(primary, |sum, part| sum.checked_add(part.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charged_alias_lengths_match_the_visited_utf8_spellings() {
        for n in [0, 1, 127, 240, 255, 256, 257, 1024] {
            let stem = format!("{}\u{2603}", "C".repeat(n));
            for path in [
                stem.clone(),
                format!("Default__{stem}"),
                format!("X.{stem}"),
                format!("/Game/Characters/{stem}"),
                format!("Default__/A/_Core/{stem}/_Core/B"),
            ] {
                let mut bytes = path.len() + group_leaf(&path).map_or(0, str::len);
                for_each_replay_path_key(&path, |key| bytes += key.len());
                assert_eq!(path_charge(&path), Some(bytes));
            }
        }
    }
}
