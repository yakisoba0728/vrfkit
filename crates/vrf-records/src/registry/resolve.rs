#![forbid(unsafe_code)]

//! Bare-name and inherited function resolution. A claimed but ambiguous
//! leaf is a terminal result, since a shorter stem could select another type.

use super::Registry;
use crate::path::{with_bytes, with_key};
use crate::{CLASS_NET_CACHE_SUFFIX, NetFieldExportGroup, has_path_separator};

impl Registry {
    // None means no spelling was present. Some(None) records a tie.
    fn first_leaf(&self, stem: &str, suffixes: &[&str]) -> Option<Option<usize>> {
        let room = self.index.longest_leaf.checked_sub(stem.len())?;
        suffixes
            .iter()
            .filter(|tail| tail.len() <= room)
            .find_map(|tail| {
                if tail.is_empty() {
                    self.index.leaf(&self.groups, stem.as_bytes())
                } else {
                    with_bytes([stem, tail], |candidate| {
                        self.index.leaf(&self.groups, candidate)
                    })
                }
            })
    }

    /// Look up a bare leaf, then the component and Blueprint spellings.
    /// Paths and empty strings are ineligible.
    #[must_use]
    pub fn unique_leaf_match(&self, bare_name: &str) -> Option<&NetFieldExportGroup> {
        if bare_name.is_empty()
            || bare_name.len() > self.index.longest_leaf
            || has_path_separator(bare_name)
        {
            return None;
        }
        let position = self
            .index
            .leaf(&self.groups, bare_name.as_bytes())
            .or_else(|| self.first_leaf(bare_name, &["Component", "_C"]))??;
        self.groups.get(position)
    }

    /// Try complete and successively shorter underscore-delimited instance
    /// names, then remove trailing digits and at most one uppercase marker.
    /// The 4096-byte limit bounds retries on very long instance names.
    #[must_use]
    pub fn resolve_cnc_for_instance_name(&self, bare_name: &str) -> Option<&NetFieldExportGroup> {
        const SUFFIXES: &[&str] = &[
            CLASS_NET_CACHE_SUFFIX,
            "Component_ClassNetCache",
            "_C_ClassNetCache",
        ];
        if bare_name.is_empty() || bare_name.len() > 4096 || has_path_separator(bare_name) {
            return None;
        }
        let prefixes = bare_name
            .rmatch_indices('_')
            .filter(|(offset, _)| *offset > 0)
            .map(|(offset, _)| &bare_name[..offset]);
        for stem in std::iter::once(bare_name).chain(prefixes) {
            if let Some(claim) = self.first_leaf(stem, SUFFIXES) {
                return self.groups.get(claim?);
            }
        }

        let stem = bare_name.trim_end_matches(|ch: char| ch.is_ascii_digit());
        if stem.is_empty() || stem == bare_name {
            return None;
        }
        if let Some(claim) = self.first_leaf(stem, SUFFIXES) {
            return self.groups.get(claim?);
        }
        let short = stem.strip_suffix(|ch: char| ch.is_ascii_uppercase())?;
        if short.is_empty() {
            return None;
        }
        self.groups.get(self.first_leaf(short, SUFFIXES)??)
    }

    /// Prefer the declaring class's `Class:Function` replay key, then a
    /// unique inherited suffix. The selector receives the queried spelling
    /// and the actual group, which can differ on a direct alias hit.
    pub fn rpc_parameter_group<'a, T>(
        &'a self,
        group_path: &str,
        function_name: &str,
        select: impl FnOnce(&str, &'a NetFieldExportGroup) -> T,
    ) -> Option<T> {
        let resolve = |key: Option<&str>| {
            if let Some(candidate) = key {
                if let Some(group) = self.get_group_by_path(candidate) {
                    return Some(select(candidate, group));
                }
            }
            let unique = &self.groups[self.index.inherited(&self.groups, function_name)?];
            Some(select(&unique.path, unique))
        };
        match group_path.strip_suffix(CLASS_NET_CACHE_SUFFIX) {
            Some(class) => with_key([class, ":", function_name], |key| resolve(Some(key))),
            None => resolve(None),
        }
    }
}
