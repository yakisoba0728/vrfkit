#![forbid(unsafe_code)]

//! Case-sensitive path spellings. Object lookups can try equivalent keys.
//! Packet declarations require the canonical spelling.

pub const CLASS_NET_CACHE_SUFFIX: &str = "_ClassNetCache";
const DEFAULT: &str = "Default__";
const CORE: &str = "/_Core/";
const CHARACTERS: &str = "/Game/Characters/";
const CHARACTERS_CORE: &str = "/Game/Characters/_Core/";

#[inline]
#[must_use]
pub fn has_path_separator(name: &str) -> bool {
    name.as_bytes()
        .iter()
        .any(|b| matches!(b, b'/' | b'.' | b':'))
}

/// Join only for the duration of a lookup. Most aliases fit the local
/// buffer. A larger key gets temporary storage with no retained capacity.
pub(crate) fn with_key<T, const N: usize>(parts: [&str; N], probe: impl FnOnce(&str) -> T) -> T {
    if parts[1..].iter().all(|s| s.is_empty()) {
        return probe(parts[0]);
    }
    with_bytes(parts, |bytes| {
        probe(std::str::from_utf8(bytes).expect("joined UTF-8 slices"))
    })
}

/// Internal index probes only need bytes. Avoid validating UTF-8 a second
/// time on a spelling composed from checked path fragments.
pub(crate) fn with_bytes<T, const N: usize>(parts: [&str; N], probe: impl FnOnce(&[u8]) -> T) -> T {
    let size = parts.iter().map(|s| s.len()).sum::<usize>();
    if size > 256 {
        return probe(parts.concat().as_bytes());
    }
    let mut storage = [0; 256];
    let mut offset = 0;
    for part in parts {
        let next = offset + part.len();
        storage[offset..next].copy_from_slice(part.as_bytes());
        offset = next;
    }
    probe(&storage[..size])
}

#[derive(Clone, Copy)]
pub(crate) enum Alias {
    StripDefault,
    AddDefault,
    StripCore(usize),
    AddCore,
}

impl Alias {
    fn default_object(path: &str) -> Option<Self> {
        if path.starts_with(DEFAULT) {
            return Some(Self::StripDefault);
        }
        (!has_path_separator(path)).then_some(Self::AddDefault)
    }

    fn core(path: &str) -> Option<Self> {
        // A fixed ASCII segment can be checked at byte offsets. Only slice
        // the UTF-8 path after matching both bounding separators.
        if let Some(at) = path
            .as_bytes()
            .windows(CORE.len())
            .position(|w| w == CORE.as_bytes())
        {
            return Some(Self::StripCore(at));
        }
        path.starts_with(CHARACTERS).then_some(Self::AddCore)
    }

    pub(crate) fn parts(self, path: &str) -> [&str; 2] {
        match self {
            Self::StripDefault => [&path[DEFAULT.len()..], ""],
            Self::AddDefault => [DEFAULT, path],
            Self::StripCore(at) => [&path[..=at], &path[at + CORE.len()..]],
            Self::AddCore => [CHARACTERS_CORE, &path[CHARACTERS.len()..]],
        }
    }
}

/// Probe the literal, then its default-object spelling, then its core alias.
/// Each alias is formed from the original. Stop at the first hit.
pub fn find_replay_path_key<T>(path: &str, mut probe: impl FnMut(&str) -> Option<T>) -> Option<T> {
    probe(path)
        .or_else(|| with_key(Alias::default_object(path)?.parts(path), &mut probe))
        .or_else(|| with_key(Alias::core(path)?.parts(path), &mut probe))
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
            None => with_key([key, CLASS_NET_CACHE_SUFFIX], &mut probe),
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
    let archetype = archetype_path?;
    let start = archetype
        .as_bytes()
        .iter()
        .rposition(|b| matches!(b, b'/' | b'.' | b':'));
    let leaf = &archetype[start.map_or(0, |pos| pos + 1)..];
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

/// Positions survive the move from a borrowed wire path into the registry.
/// Checkpoint collision probes, admission and indexing share this analysis.
#[derive(Clone, Copy)]
pub(crate) struct GroupKeys {
    aliases: [Option<Alias>; 2],
    leaf_len: usize,
}

impl GroupKeys {
    pub(crate) fn new(path: &str) -> Self {
        Self {
            aliases: [Alias::default_object(path), Alias::core(path)],
            leaf_len: group_leaf(path).map_or(0, str::len),
        }
    }

    pub(crate) fn leaf(self, path: &str) -> Option<&str> {
        (self.leaf_len > 0).then(|| &path[path.len() - self.leaf_len..])
    }

    pub(crate) fn aliases(self) -> impl Iterator<Item = Alias> {
        self.aliases.into_iter().flatten()
    }

    /// Charge each claimant independently even when two groups share a key.
    pub(crate) fn charge(self, path: &str) -> Option<usize> {
        let primary = path.len().checked_mul(2)?.checked_add(self.leaf_len)?;
        self.aliases()
            .flat_map(|alias| alias.parts(path))
            .try_fold(primary, |sum, part| sum.checked_add(part.len()))
    }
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
                assert_eq!(GroupKeys::new(&path).charge(&path), Some(bytes));
            }
        }
    }
}
