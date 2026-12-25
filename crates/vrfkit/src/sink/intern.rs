//! String sharing for the two name columns of `fields.parquet`. A hit
//! costs a refcount and lets buffered rows share the text. Arrow sees only
//! `&str`, so cache admission has no effect on Parquet bytes.

use std::sync::Arc;

use vrf_schema::FxHashSet;

/// The two sets share this limit. It affects sharing only, never the spelling.
const MAX_POOLED_NAMES: usize = 65_536;

/// Reclaim unused strings after this much new declaration or path text.
/// Live rows and memo entries can share more than this.
const PRUNE_INTERVAL_BYTES: usize = 4 * 1024 * 1024;

/// One long function prefix can be repeated for thousands of wire handles.
/// Allow 4 MiB of new display text for the lifetime of the pool, and another
/// 4 MiB for recent names that rows can share even after that first limit.
const FORMATTED_BYTES_PER_SET: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct NameInterner {
    pool: NamePool,
    scratch: String,
}

impl NameInterner {
    /// Share a declaration or path.
    pub fn intern(&mut self, s: &str) -> Arc<str> {
        self.pool.intern(s, false).0
    }

    /// Build a display name in the reusable scratch buffer.
    pub fn intern_fmt(&mut self, f: impl FnOnce(&mut String)) -> Arc<str> {
        self.intern_fmt_with_status(f).0
    }

    /// Also report whether a parameter plan may keep a copy of the handle.
    /// Only the primary set can lend names to a long-lived cache.
    pub fn intern_fmt_with_status(&mut self, f: impl FnOnce(&mut String)) -> (Arc<str>, bool) {
        self.scratch.clear();
        f(&mut self.scratch);
        self.pool.intern(&self.scratch, true)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.pool.len()
    }
}

#[derive(Debug, Clone, Default)]
struct NamePool {
    primary: FxHashSet<Arc<str>>,
    plain_bytes_since_prune: usize,
    /// Lifetime allowance used by generated names. Pruning does not refund it.
    formatted_bytes: usize,
    recent: FxHashSet<Arc<str>>,
    recent_bytes: usize,
}

impl NamePool {
    fn len(&self) -> usize {
        self.primary.len() + self.recent.len()
    }

    fn intern(&mut self, s: &str, formatted: bool) -> (Arc<str>, bool) {
        if let Some(existing) = self.primary.get(s) {
            return (Arc::clone(existing), true);
        }
        if !formatted {
            // Count misses even at capacity so obsolete names can make way
            // for new ones. Removing a live name here could force each row
            // to allocate its own copy on the next lookup.
            self.plain_bytes_since_prune = self.plain_bytes_since_prune.saturating_add(s.len());
            if self.plain_bytes_since_prune > PRUNE_INTERVAL_BYTES {
                self.primary.retain(|name| Arc::strong_count(name) > 1);
                self.plain_bytes_since_prune = 0;
            }
        }
        let charge = if formatted { s.len() } else { 0 };
        let recent = charge > FORMATTED_BYTES_PER_SET - self.formatted_bytes;
        if recent {
            if let Some(existing) = self.recent.get(s) {
                return (Arc::clone(existing), false);
            }
        }

        let name: Arc<str> = Arc::from(s);
        if self.primary.len() == MAX_POOLED_NAMES || charge > FORMATTED_BYTES_PER_SET {
            return (name, false);
        }
        // Only rows and the recent set share these names. Clearing this set
        // releases the text as soon as its last row leaves the pipeline.
        if self.len() == MAX_POOLED_NAMES
            || (recent && charge > FORMATTED_BYTES_PER_SET - self.recent_bytes)
        {
            self.recent.clear();
            self.recent_bytes = 0;
        }
        if recent {
            self.recent.insert(Arc::clone(&name));
            self.recent_bytes += charge;
        } else {
            self.primary.insert(Arc::clone(&name));
            self.formatted_bytes += charge;
        }
        (name, !recent)
    }
}

/// Append the canonical decimal form of `value` to `out`, without the
/// formatting machinery the composed names would otherwise pay per row.
pub fn push_u32(out: &mut String, mut value: u32) {
    let mut digits = [0u8; 10];
    let mut len = 0;
    loop {
        digits[len] = b'0' + (value % 10) as u8;
        len += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    for &digit in digits[..len].iter().rev() {
        out.push(digit as char);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Equal text shares one allocation; `Arc::ptr_eq` is how to observe it.
    #[test]
    fn equal_names_share_one_allocation() {
        let mut interner = NameInterner::default();
        let a = interner.intern("/Script/ShooterGame.ShooterCharacter");
        let b = interner.intern("/Script/ShooterGame.ShooterCharacter");
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(interner.len(), 1);
    }

    /// The built-in-place path must agree with the plain one, including sharing.
    #[test]
    fn a_formatted_name_pools_with_its_plain_twin() {
        let mut interner = NameInterner::default();
        let plain = interner.intern("Fire.Damage");
        let built = interner.intern_fmt(|out| {
            out.push_str("Fire.");
            out.push_str("Damage");
        });
        assert_eq!(&*built, "Fire.Damage");
        assert!(Arc::ptr_eq(&plain, &built));
        assert_eq!(interner.len(), 1);
    }

    /// Past the cap the pool stops growing but `intern` still returns the
    /// right text: a name storm costs sharing, never correctness.
    #[test]
    fn the_pool_stops_growing_but_never_stops_being_correct() {
        let mut interner = NameInterner::default();
        for i in 0..(MAX_POOLED_NAMES + 64) {
            let name = interner.intern_fmt(|out| {
                out.push_str("Fn._h");
                push_u32(out, i as u32);
            });
            assert_eq!(&*name, format!("Fn._h{i}"));
        }
        assert_eq!(interner.len(), MAX_POOLED_NAMES);
        // A name minted after the cap is still correct, just unshared.
        let over = interner.intern("a name the pool never saw");
        assert_eq!(&*over, "a name the pool never saw");
        assert!(!Arc::ptr_eq(&over, &interner.intern(&over)));
    }

    #[test]
    fn new_declarations_release_unused_text_but_keep_live_paths_shared() {
        let mut names = NameInterner::default();
        let path = names.intern("/Script/Game.Live");
        let obsolete = Arc::downgrade(&names.intern("/Script/Game.Old"));
        let prefix = "x".repeat(128 * 1024);
        for handle in 0..80 {
            let text = format!("{prefix}{handle}");
            assert_eq!(&*names.intern(&text), text);
        }
        assert!(obsolete.upgrade().is_none());
        assert!(Arc::ptr_eq(&path, &names.intern(&path)));
        assert!(names.len() <= 1 + PRUNE_INTERVAL_BYTES / prefix.len());
    }

    #[test]
    fn generated_names_at_the_byte_limit_can_outlive_the_recent_set() {
        let mut pool = NamePool::default();
        let mut block = "x".repeat(FORMATTED_BYTES_PER_SET);
        let (first, cacheable) = pool.intern(&block, true);
        assert!(cacheable);
        assert!(Arc::ptr_eq(&first, &pool.intern(&block, true).0));
        assert_eq!(pool.formatted_bytes, block.len());

        let (row, cacheable) = pool.intern("recent", true);
        assert!(!cacheable);
        assert!(Arc::ptr_eq(&row, &pool.intern("recent", true).0));
        block.replace_range(..1, "y");
        assert!(!pool.intern(&block, true).1);
        assert_eq!(pool.recent_bytes, block.len());
        assert_eq!(Arc::strong_count(&row), 1);
        assert_eq!(&*row, "recent");

        block.push('z');
        let (large, cacheable) = pool.intern(&block, true);
        assert!(!cacheable);
        assert_eq!(Arc::strong_count(&large), 1);
        assert_eq!(&*large, block);
        assert_eq!(pool.len(), 2);
    }

    #[test]
    fn push_u32_matches_decimal_formatting() {
        let mut out = String::new();
        for value in [0u32, 1, 9, 10, 99, 100, 12345, u32::MAX] {
            out.clear();
            push_u32(&mut out, value);
            assert_eq!(out, value.to_string());
        }
    }
}
