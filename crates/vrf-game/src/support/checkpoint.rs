#![forbid(unsafe_code)]

//! Indexed reads borrow a caller-supplied driver so the same projection can
//! run with a native CheckpointReader or with portable snapshot records.
use std::sync::Arc;
use vrf_engine::{CheckpointEvent, CheckpointMetadata};

/// The single-use visitor accepted by indexed read callbacks. A native
/// reader can supply `|i, opts, consume| file.read(i, opts, consume)`.
pub type CheckpointVisitor<'a, E> = dyn FnMut(CheckpointEvent<'_>) -> Result<(), E> + 'a;

pub(crate) struct Key {
    pub index: u32,
    id: Option<Arc<str>>,
}

impl Key {
    pub fn new(index: u32) -> Self {
        Self { index, id: None }
    }
    pub fn matches(&self, checkpoint: &CheckpointMetadata) -> bool {
        let id = &checkpoint.identity;
        self.index == id.checkpoint_index
            && self
                .id
                .as_ref()
                .is_none_or(|known| known == &id.checkpoint_id)
    }
    pub fn accept(&mut self, checkpoint: &CheckpointMetadata) -> bool {
        if !self.matches(checkpoint) {
            return false;
        }
        self.id
            .get_or_insert_with(|| checkpoint.identity.checkpoint_id.clone());
        true
    }
}

pub(crate) fn identity<'a>(event: &'a CheckpointEvent<'_>) -> &'a vrf_records::CheckpointIdentity {
    match event {
        CheckpointEvent::Metadata(meta)
        | CheckpointEvent::Records {
            checkpoint: meta, ..
        } => &meta.identity,
        CheckpointEvent::GuidEntry(r) => &r.checkpoint,
        CheckpointEvent::ExportGroup(r) => &r.checkpoint,
        CheckpointEvent::ExportField(r) => &r.checkpoint,
        CheckpointEvent::Summary(s) => &s.metadata.identity,
    }
}
