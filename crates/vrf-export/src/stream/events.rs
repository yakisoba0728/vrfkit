#![forbid(unsafe_code)]

use vrf_container::{
    EventChunk, EventValidation, EventValidationError, known_event_word_count, validate_known_event,
};

use crate::EventRecord;

/// Structural event counts. Outer trailing bytes are accounted separately
/// and do not invalidate a matching inner layout.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventStats {
    pub trailing_bytes: u64,
    pub layout_mismatches: u64,
    pub first_layout_mismatch: Option<String>,
    pub payloads_decoded: u64,
    pub payload_unknown_groups: u64,
}

impl EventStats {
    /// Keep the exact event payload regardless of whether its group or
    /// measured inner layout is recognized.
    pub fn project(&mut self, event: EventChunk<'_>) -> EventRecord {
        let payload = event.payload;
        let mut row = self.metadata(event);
        row.raw_payload = payload.to_vec();
        row
    }

    pub(super) fn metadata(&mut self, event: EventChunk<'_>) -> EventRecord {
        self.trailing_bytes += event.trailing_bytes as u64;
        let overlay = match validate_known_event(&event, EventValidation::Layout) {
            Ok(value) => {
                self.payloads_decoded += 1;
                Some(value)
            }
            Err(EventValidationError::UnknownGroup) => {
                self.payload_unknown_groups += 1;
                None
            }
            Err(_) => {
                self.layout_mismatches += 1;
                self.first_layout_mismatch.get_or_insert_with(|| {
                    let group = &event.group;
                    let words = known_event_word_count(group).unwrap_or_default();
                    let bytes = event.payload.len();
                    format!(
                        "{group} declared {words} word(s), public tag/name and millisecond time \
                         but its {bytes}-byte payload does not fit that layout"
                    )
                });
                None
            }
        };
        let parsed = overlay.as_ref();
        EventRecord {
            id: event.id,
            group: event.group,
            metadata: event.metadata,
            time1: event.time1,
            time2: event.time2,
            payload_size: event.size_in_bytes,
            raw_payload: Vec::new(),
            word0: parsed.and_then(|p| p.words.first().copied()),
            word1: parsed.and_then(|p| p.words.get(1).copied()),
            payload_tag: parsed.map(|p| p.tag),
            payload_seconds: parsed.map(|p| p.seconds),
            payload_name: overlay.map(|p| p.name),
        }
    }
}
