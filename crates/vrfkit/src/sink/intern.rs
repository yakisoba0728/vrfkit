//! A string pool for the two name columns of `fields.parquet`: a row's name
//! costs a refcount, not an allocation (the lookup still hashes), and buffered
//! rows share one copy. Arrow sees only `&str`, so the Parquet bytes do not
//! depend on it. Counts: docs/PERFORMANCE_NOTES.md#name-interning.

use std::sync::Arc;

use vrf_schema::FxHashSet;

/// Ceiling on pooled names, a bound on wire-driven input: an unnamed RPC
/// parameter is `"{function}._h{handle}"` with the handle off the wire. Past the
/// cap `intern` still returns a correct, unshared `Arc<str>`. The reference
/// replay pools 4,557 names.
const MAX_POOLED_NAMES: usize = 65_536;

/// Pool of interned names, plus the scratch buffer [`Self::intern_fmt`] builds
/// them in so no caller allocates a `String` only to throw it away.
#[derive(Debug, Clone, Default)]
pub struct NameInterner {
    pool: FxHashSet<Arc<str>>,
    scratch: String,
}

impl NameInterner {
    /// Pool `s` and return the shared handle.
    pub fn intern(&mut self, s: &str) -> Arc<str> {
        pooled(&mut self.pool, s)
    }

    /// Build a name with `f` in the scratch buffer, then pool it: the
    /// allocation-free path for the composed names (RPC parameters, array
    /// leaves, struct-blob members), which are the majority of rows.
    pub fn intern_fmt(&mut self, f: impl FnOnce(&mut String)) -> Arc<str> {
        let Self { pool, scratch } = self;
        scratch.clear();
        f(scratch);
        pooled(pool, scratch)
    }

    /// Number of distinct names currently pooled. Diagnostic only.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.pool.len()
    }
}

/// The pooled handle for `s`, pooled now if it is new and the pool is under
/// [`MAX_POOLED_NAMES`].
fn pooled(pool: &mut FxHashSet<Arc<str>>, s: &str) -> Arc<str> {
    if let Some(existing) = pool.get(s) {
        return Arc::clone(existing);
    }
    let interned: Arc<str> = Arc::from(s);
    if pool.len() < MAX_POOLED_NAMES {
        pool.insert(Arc::clone(&interned));
    }
    interned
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
