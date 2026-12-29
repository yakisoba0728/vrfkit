//! Source-ordered declarations and binary-search indexes.
//!
//! Inspect the uppercase slices when exporting the complete catalog.
//! Use a [Catalog] to select measured candidates for one exact stream.
//! A match is only a candidate until the caller validates the live packet schema.

mod analytics;
mod facts;
mod packed;
mod support;
pub use analytics::Metric;
pub use facts::*;
pub use support::*;

use crate::{
    BuildId, BuildMask, DeclarationKey, DeclarationKind, Scope,
    pool::{SliceRef, StrRef},
};
use packed::*;
use std::cmp::Ordering;

include!(concat!(env!("OUT_DIR"), "/reflection.rs"));

// The comparison borrows a live packet, but its result only borrows the catalog.
struct Matches<T: ?Sized + 'static> {
    rows: &'static T,
    ordinals: std::slice::Iter<'static, u16>,
}

impl<T: std::ops::Index<usize> + ?Sized> Iterator for Matches<T> {
    type Item = &'static T::Output;

    fn next(&mut self) -> Option<Self::Item> {
        self.ordinals.next().map(|&i| &self.rows[usize::from(i)])
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.ordinals.size_hint()
    }
}

impl<T: std::ops::Index<usize> + ?Sized> ExactSizeIterator for Matches<T> {}

fn ordinals<T>(
    rows: &[T],
    index: &'static [u16],
    compare: impl Fn(&T) -> Ordering,
) -> &'static [u16] {
    let start = index.partition_point(|&i| compare(&rows[usize::from(i)]).is_lt());
    let tail = &index[start..];
    let count = tail.partition_point(|&i| compare(&rows[usize::from(i)]).is_eq());
    &tail[..count]
}

fn select<T>(
    rows: &'static [T],
    index: &'static [u16],
    compare: impl Fn(&T) -> Ordering,
) -> Matches<[T]> {
    Matches {
        rows,
        ordinals: ordinals(rows, index, compare).iter(),
    }
}

fn unique<T>(mut iter: impl Iterator<Item = T>) -> Option<T> {
    let first = iter.next()?;
    iter.next().is_none().then_some(first)
}

pub fn instance_value(crc: u32) -> Option<&'static InstanceValue> {
    INSTANCE_VALUES_ROWS
        .select(INSTANCE_VALUES_BY_CRC, |r| r.compatible_checksum.cmp(&crc))
        .next()
}

pub fn spelling_crc(crc: u32) -> Option<u32> {
    select(SPELLINGS, SPELLINGS_BY_CRC, |r| {
        r.compatible_checksum.cmp(&crc)
    })
    .next()
    .map(|r| r.spelling_crc)
}

/// A generated name needs both the exact prefix and the full spelling fingerprint.
pub fn spelling(actual: &str, name: &str, fingerprint: Option<u32>) -> bool {
    match fingerprint {
        Some(crc) => {
            name.strip_suffix('*')
                .is_some_and(|s| crate::generated_name(actual, s))
                && crate::property_checksum(actual, "TArray", 0) == Some(crc)
        }
        None => actual == name,
    }
}

pub fn parameter_name(actual: &str, name: &str, crc: u32) -> bool {
    if name.ends_with('*') {
        spelling_crc(crc).is_some_and(|fp| spelling(actual, name, Some(fp)))
    } else {
        actual == name
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Bindings {
    Analytics,
    Arrays,
    Properties,
}

struct Index {
    rows: &'static Rows<PackedBinding>,
    crc: &'static [u16],
    receiver: &'static [u16],
    field: &'static [u16],
}

impl Bindings {
    fn index(self) -> Index {
        match self {
            Self::Analytics => Index {
                rows: &ANALYTICS_ROWS,
                crc: ANALYTICS_BY_CRC,
                receiver: ANALYTICS_BY_RECEIVER,
                field: ANALYTICS_BY_FIELD,
            },
            Self::Arrays => Index {
                rows: &ARRAYS_ROWS,
                crc: ARRAYS_BY_CRC,
                receiver: ARRAYS_BY_RECEIVER,
                field: ARRAYS_BY_FIELD,
            },
            Self::Properties => Index {
                rows: &PROPERTIES_ROWS,
                crc: PROPERTIES_BY_CRC,
                receiver: PROPERTIES_BY_RECEIVER,
                field: PROPERTIES_BY_FIELD,
            },
        }
    }

    /// All builds. A nonempty result distinguishes a declaration refusal from an unknown checksum.
    pub fn by_checksum(self, crc: u32) -> impl ExactSizeIterator<Item = &'static Binding> {
        let index = self.index();
        index
            .rows
            .select(index.crc, |r| r.compatible_checksum.cmp(&crc))
    }

    /// Keep source order even when argument groups are inherited.
    pub fn by_receiver(
        self,
        crc: u32,
        receiver: &str,
    ) -> impl ExactSizeIterator<Item = &'static Binding> + use<> {
        let index = self.index();
        index.rows.select(index.receiver, |r| {
            r.compatible_checksum
                .cmp(&crc)
                .then_with(|| r.receiver.cmp(receiver))
        })
    }
}

/// A cheap copyable selector. This does not hold any live declarations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Catalog {
    pub build: BuildId,
    pub scope: Scope,
}

impl Catalog {
    pub const fn new(build: BuildId, scope: Scope) -> Self {
        Self { build, scope }
    }

    pub fn for_branch(branch: &str, scope: Scope) -> Option<Self> {
        Some(Self::new(BuildId::for_branch(branch)?, scope))
    }

    pub const fn admits(self, mask: BuildMask) -> bool {
        mask.contains(self.build, self.scope)
    }

    pub fn bindings(self, table: Bindings, crc: u32) -> impl Iterator<Item = &'static Binding> {
        table
            .by_checksum(crc)
            .filter(move |r| self.admits(r.coverage))
    }

    /// Require one matching physical field, receiver, slot count and owner.
    /// Consumers still check [Binding::counter] and the value itself.
    pub fn resolve(self, table: Bindings, live: LiveBinding<'_>) -> Option<&'static Binding> {
        unique(
            table
                .by_receiver(live.field().crc(), live.receiver.group())
                .filter(|b| self.admits(b.coverage) && b.matches_live(live)),
        )
    }

    /// Search by declaration, using the physical field (parameter) group on RPCs.
    pub fn lookup(
        self,
        table: Bindings,
        key: DeclarationKey<'_>,
    ) -> impl Iterator<Item = &'static Binding> {
        let index = table.index();
        index
            .rows
            .select(index.field, |b| {
                b.compatible_checksum
                    .cmp(&key.crc())
                    .then_with(|| b.field().cmp(&(key.group().as_bytes(), key.handle())))
            })
            .filter(move |r| self.admits(r.coverage) && r.matches(key))
    }

    /// All measured shapes at this outer method slot, in source order.
    pub fn methods(
        self,
        receiver: &str,
        handle: u32,
    ) -> impl Iterator<Item = &'static Method> + use<> {
        METHODS_ROWS
            .select(METHODS_BY_KEY, |m| {
                m.receiver.cmp(receiver).then_with(|| m.handle.cmp(&handle))
            })
            .filter(move |m| self.admits(m.coverage))
    }

    pub fn functions(
        self,
        key: DeclarationKey<'_>,
    ) -> impl Iterator<Item = &'static Method> + use<> {
        let function = key.kind() == DeclarationKind::Function;
        METHODS_ROWS
            .select(METHODS_BY_DECLARATION, |m| {
                m.compatible_checksum
                    .cmp(&key.crc())
                    .then_with(|| m.receiver.cmp(key.group()))
                    .then_with(|| m.handle.cmp(&key.handle()))
                    .then_with(|| m.name.cmp(key.name()))
            })
            .filter(move |m| function && self.admits(m.coverage))
    }

    pub fn argument(self, group: ParameterGroup, handle: u32) -> Option<&'static Parameter> {
        unique(
            ARGUMENTS_ROWS
                .select(ARGUMENTS_BY_KEY, |r| {
                    r.group
                        .cmp(group.path)
                        .then_with(|| (r.slots, r.handle).cmp(&(group.slots, handle)))
                })
                .filter(|r| self.admits(r.coverage)),
        )
    }

    pub fn parameter(self, method: &Method, handle: u32) -> Option<&'static Parameter> {
        if !self.admits(method.coverage) || handle >= 64 || method.transmitted & (1 << handle) == 0
        {
            return None;
        }
        self.argument(method.parameters?, handle)
    }

    /// Array edges use a relative handle. Caller verifies the live repeated type, if present.
    pub fn member(
        self,
        root: u32,
        parent: u32,
        relative: u32,
        crc: u32,
        name: &str,
    ) -> Option<&'static Member> {
        MEMBERS_ROWS
            .select(MEMBERS_BY_KEY, |r| {
                (r.compatible_checksum, r.root, r.parent, r.relative_handle)
                    .cmp(&(crc, root, parent, relative))
            })
            .find(|r| self.admits(r.coverage) && spelling(name, r.name, r.spelling_crc))
    }

    pub fn resize(self, crc: u32) -> Resize {
        if select(RESIZES, RESIZES_BY_CRC, |r| r.compatible_checksum.cmp(&crc))
            .any(|r| self.admits(r.coverage))
        {
            Resize::AllowDoubleZero
        } else {
            Resize::RequireEdits
        }
    }

    pub fn ground(self, slots: u32, handle: u32) -> Option<&'static Ground> {
        GROUND_ROWS
            .select(GROUND_BY_KEY, |r| (r.slots, r.handle).cmp(&(slots, handle)))
            .find(|r| self.admits(r.coverage))
    }

    pub fn ground_source(self, receiver: &str, handle: u32) -> Option<&'static GroundSource> {
        GROUND_SOURCES_ROWS
            .select(SOURCES_BY_KEY, |r| {
                r.receiver.cmp(receiver).then_with(|| r.handle.cmp(&handle))
            })
            .find(|r| self.admits(r.coverage))
    }

    /// Additional evidence can be required before publishing this empirical description.
    pub fn label(self, crc: u32, raw: u32) -> Option<&'static str> {
        select(&LABELS_DATA, LABELS_BY_KEY, |r| {
            (r.compatible_checksum, r.raw).cmp(&(crc, raw))
        })
        .find(|r| self.admits(r.coverage))
        .map(|r| r.observed_behavior.get())
    }

    pub fn reward_shape(self, name: &str, key: [u32; 5]) -> Option<&'static RewardShape> {
        REWARD_SHAPES_ROWS
            .select(REWARDS_BY_KEY, |r| {
                r.name.cmp(name).then_with(|| r.key.cmp(&key))
            })
            .find(|r| self.admits(r.coverage))
    }

    /// Candidate lookup uses the base instance name. Check [Instance::matches_name]
    /// and the actor registration before accepting a placement.
    pub fn instance_methods(
        self,
        name: &str,
    ) -> impl Iterator<Item = &'static InstanceMethod> + use<> {
        let base = base_name(name);
        INSTANCE_METHODS_ROWS
            .select(INSTANCE_METHODS_BY_NAME, |r| r.instance.name.cmp(base))
            .filter(move |r| self.admits(r.coverage))
    }

    pub fn instance_calls(
        self,
        name: &str,
        handle: u32,
    ) -> impl Iterator<Item = &'static InstanceMethod> + use<> {
        let base = base_name(name);
        INSTANCE_METHODS_ROWS
            .select(INSTANCE_METHODS_BY_KEY, |r| {
                r.instance
                    .name
                    .cmp(base)
                    .then_with(|| r.handle.cmp(&handle))
            })
            .filter(move |r| self.admits(r.coverage))
    }

    pub fn instance_parameter(
        self,
        group: ParameterGroup,
        parent: Option<u32>,
        handle: u32,
    ) -> Option<&'static InstanceParameter> {
        unique(
            INSTANCE_PARAMETERS_ROWS
                .select(INSTANCE_PARAMETERS_BY_KEY, |r| {
                    r.group
                        .cmp(group.path)
                        .then_with(|| (r.slots, r.handle).cmp(&(group.slots, handle)))
                })
                .filter(|r| self.admits(r.coverage) && r.parent == parent),
        )
    }

    pub fn instance_properties(
        self,
        name: &str,
    ) -> impl Iterator<Item = &'static InstanceProperty> + use<> {
        let base = base_name(name);
        INSTANCE_PROPERTIES_ROWS
            .select(INSTANCE_PROPERTIES_BY_NAME, |r| r.instance.name.cmp(base))
            .filter(move |r| self.admits(r.coverage))
    }

    pub fn instance_bindings(
        self,
        name: &str,
        handle: u32,
    ) -> impl Iterator<Item = &'static InstanceBinding> + use<> {
        let base = base_name(name);
        INSTANCE_BINDINGS_ROWS
            .select(INSTANCE_BINDINGS_BY_KEY, |b| {
                let group = &INSTANCE_PROPERTIES_DATA[usize::from(b.group)];
                group
                    .instance
                    .name
                    .cmp(base)
                    .then_with(|| b.handle.cmp(&handle))
            })
            .filter(move |b| self.admits(b.group.coverage))
    }
}

fn base_name(name: &str) -> &str {
    name.split_once("_UAID_").map_or(name, |(base, _)| base)
}
