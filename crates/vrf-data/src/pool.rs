//! Pointer-free references into the catalog. A single string literal holds the
//! interned bytes. There is no address for the loader to fix up per descriptor.

include!(concat!(env!("OUT_DIR"), "/strings.rs"));

// A named allocation also lets rustc refer to the backing data by symbol
// instead of hashing the whole string literal for each exported subslice.
const POOL: &str = match std::str::from_utf8(&BYTES) {
    Ok(text) => text,
    Err(_) => panic!("invalid catalog text"),
};

#[derive(Clone, Copy)]
pub(crate) struct StrRef(pub(crate) u32);

impl StrRef {
    const fn parts(self) -> (usize, usize) {
        let start = (self.0 >> LENGTH_BITS) as usize;
        let len = (self.0 & ((1 << LENGTH_BITS) - 1)) as usize;
        (start, len)
    }

    // str ordering is bytewise. A binary search can compare several keys
    // without checking UTF-8 boundaries on every probe.
    pub(crate) fn bytes(self) -> &'static [u8] {
        let (start, len) = self.parts();
        &BYTES[start..start + len]
    }

    pub(crate) fn cmp(self, text: &str) -> std::cmp::Ordering {
        self.bytes().cmp(text.as_bytes())
    }

    pub(crate) const fn get(self) -> &'static str {
        let (start, len) = self.parts();
        POOL.split_at(start).1.split_at(len).0
    }

    pub(crate) const fn optional(text: Option<Self>) -> Option<&'static str> {
        match text {
            Some(s) => Some(s.get()),
            None => None,
        }
    }
}

// Keep the public static slices available to callers that enumerate them.
// Only those callers link the expanded rows. Indexed lookups use the compact
// input directly, with exactly the same conversion as the public slice.
macro_rules! expanded {
    ($data:ident) => {{
        let mut rows = [$data[0].expand(); $data.len()];
        let mut i = 1;
        while i < rows.len() {
            rows[i] = $data[i].expand();
            i += 1;
        }
        rows
    }};
}

pub(crate) use expanded;

// Some APIs return a contiguous static slice. Keep its storage in zeroed
// memory and populate it only when requested, without a heap allocation.
macro_rules! cached_slice {
    ($data:ident, $ty:ty) => {{
        static CACHE: std::sync::OnceLock<[$ty; $data.len()]> = std::sync::OnceLock::new();
        CACHE.get_or_init(|| std::array::from_fn(|i| $data[i].expand()))
    }};
}

pub(crate) use cached_slice;

#[derive(Clone, Copy)]
pub(crate) struct SliceRef(pub(crate) u16, pub(crate) u16);

impl SliceRef {
    pub(crate) const fn get<T>(self, pool: &[T]) -> &[T] {
        pool.split_at(self.1 as usize).0.split_at(self.0 as usize).1
    }
}

pub(crate) trait Packed: Copy + 'static {
    type Row: 'static;
    fn row(self) -> Self::Row;
}

// Fields without a conversion have exactly their public type. Keep the
// conversion const so the source-order slices need no runtime initialization.
macro_rules! packed {
    ($stored:ident => $public:ident {
        $($field:ident : $ty:ty $(=> $convert:path)?,)*
    }) => {
        #[derive(Clone, Copy)]
        pub(super) struct $stored {
            $(pub(super) $field: $ty,)*
        }
        impl $stored {
            pub(super) const fn expand(self) -> $public {
                let Self { $($field,)* } = self;
                $($(let $field = $convert($field);)?)*
                $public { $($field,)* }
            }
        }
        impl $crate::pool::Packed for $stored {
            type Row = $public;
            fn row(self) -> $public {
                self.expand()
            }
        }
    };
}

pub(crate) use packed;
