#![forbid(unsafe_code)]

//! Packet storage is recycled only after a callback returns. Interning owns
//! no wire semantics. A name that misses every pool still has the same text.

use smallvec::{SmallVec, smallvec};
use std::fmt::{Arguments, Write};
use std::sync::Arc;
use vrf_base::BitSpan;
use vrf_records::{FieldRecord, FieldValue, FxHashSet};

const POOL_BYTES: usize = 4 << 20;
const LIMIT: usize = 65_536;

#[derive(Default)]
pub(super) struct Names {
    plain: FxHashSet<Arc<str>>,
    recent: FxHashSet<Arc<str>>,
    added: usize,
    generated: usize,
    recent_bytes: usize,
    scratch: String,
}

impl Names {
    pub fn get(&mut self, text: &str) -> Arc<str> {
        if let Some(shared) = self.plain.get(text) {
            return shared.clone();
        }
        self.added = self.added.saturating_add(text.len());
        if self.added > POOL_BYTES {
            self.plain.retain(|s| Arc::strong_count(s) > 1);
            self.added = 0;
        }
        let name = Arc::from(text);
        self.admit(&name);
        name
    }

    fn admit(&mut self, name: &Arc<str>) {
        if self.plain.len() == LIMIT {
            return;
        }
        if self.plain.len() + self.recent.len() >= LIMIT {
            self.recent.clear();
            self.recent_bytes = 0;
        }
        self.plain.insert(name.clone());
    }

    /// Only permanently budgeted generated names may be stored in a plan.
    fn generated(&mut self) -> (Arc<str>, bool) {
        let size = self.scratch.len();
        let result = if let Some(s) = self.plain.get(self.scratch.as_str()) {
            (s.clone(), true)
        } else if self.generated + size <= POOL_BYTES && self.plain.len() < LIMIT {
            self.generated += size;
            let name = Arc::from(self.scratch.as_str());
            self.admit(&name);
            (name, true)
        } else if let Some(s) = self.recent.get(self.scratch.as_str()) {
            (s.clone(), false)
        } else {
            let name: Arc<str> = Arc::from(self.scratch.as_str());
            if size <= POOL_BYTES && self.plain.len() < LIMIT {
                if self.recent_bytes + size > POOL_BYTES
                    || self.plain.len() + self.recent.len() >= LIMIT
                {
                    self.recent.clear();
                    self.recent_bytes = 0;
                }
                self.recent.insert(name.clone());
                self.recent_bytes += size;
            }
            (name, false)
        };
        if self.scratch.capacity() > 4096 {
            self.scratch = String::new();
        }
        result
    }

    pub fn join(&mut self, parts: &[&str]) -> Arc<str> {
        self.scratch.clear();
        self.scratch.extend(parts.iter().copied());
        self.generated().0
    }

    pub fn format(&mut self, args: Arguments<'_>) -> Arc<str> {
        self.scratch.clear();
        let _ = self.scratch.write_fmt(args);
        self.generated().0
    }

    pub fn parameter(
        &mut self,
        function: &str,
        parameter: Option<&str>,
        slot: u32,
    ) -> (Arc<str>, bool) {
        self.scratch.clear();
        self.scratch.push_str(function);
        self.scratch.push('.');
        match parameter {
            Some(name) => self.scratch.push_str(name),
            None => {
                let _ = write!(self.scratch, "_h{slot}");
            }
        }
        self.generated()
    }
}

pub(super) type Raw = SmallVec<[u8; 16]>;

#[derive(Default)]
pub(super) struct Pool {
    raw: [Vec<Raw>; 32],
    strings: [Vec<String>; 7],
}

impl Pool {
    pub fn recycle(&mut self, rows: &mut Vec<FieldRecord>) {
        while let Some(row) = rows.pop() {
            if let FieldValue::Str(mut text) = row.value {
                if text.capacity() <= 192 {
                    let bucket = &mut self.strings[text.capacity() / 32];
                    if bucket.len() < 4 {
                        text.clear();
                        bucket.push(text);
                    }
                }
            }
            if let Some(raw) = row.raw_bits {
                if let Some(bucket) = self.raw.get_mut(raw.len().wrapping_sub(17)) {
                    if bucket.len() < 8 && raw.len() == raw.capacity() {
                        bucket.push(raw);
                    }
                }
            }
        }
    }

    pub fn copy(&mut self, payload: BitSpan<'_>) -> Option<Raw> {
        let n = payload.byte_len();
        if n == 0 {
            return None;
        }
        if n <= 8 {
            let bits = payload.cursor().read_bits(payload.bit_len() as u32).ok()?;
            return Some(SmallVec::from_buf_and_len(
                u128::from(bits).to_le_bytes(),
                n,
            ));
        }
        let mut raw = if n <= 16 {
            SmallVec::from_buf_and_len([0; 16], n)
        } else {
            self.raw
                .get_mut(n - 17)
                .and_then(Vec::pop)
                .unwrap_or_else(|| smallvec![0; n])
        };
        payload
            .copy_to(&mut raw)
            .expect("buffer matches the validated span");
        Some(raw)
    }

    pub fn text(&mut self, capacity: usize) -> String {
        self.strings
            .get_mut(capacity / 32)
            .and_then(Vec::pop)
            .unwrap_or_else(|| String::with_capacity(capacity))
    }

    pub fn copy_text(&mut self, text: &str) -> String {
        let mut output = self.text(text.len());
        output.push_str(text);
        output
    }
}
