#![forbid(unsafe_code)]

use super::{History, public_leaf};
use crate::RecordProvenance;
use std::fmt::{self, Write};
use vrf_base::json::{Optional, ascii};

pub(crate) fn array<T>(
    out: &mut String,
    values: &[T],
    write_item: impl Fn(&mut String, &T) -> fmt::Result,
) -> fmt::Result {
    out.push('[');
    for (i, item) in values.iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        write_item(out, item)?;
    }
    out.write_char(']')
}

pub(crate) fn source(out: &mut String, row: RecordProvenance, ordinal: u64) -> fmt::Result {
    write!(
        out,
        concat!(
            r#""packet_id":{},"time_ms":{},"channel_index":{},"#,
            r#""actor_net_guid":{},"object_net_guid":{},"field_row_ordinal":{}"#,
        ),
        row.packet_id,
        row.time_ms,
        row.channel_index,
        row.actor_net_guid,
        Optional(row.object_net_guid),
        ordinal,
    )
}

impl History {
    /// Compact ASCII JSON with a final newline and no replay metadata.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out).expect("writing to String");
        out
    }

    fn write_json(&self, out: &mut String) -> fmt::Result {
        write!(
            out,
            r#"{{"refused":{},"identity_error":{},"observations":"#,
            self.refused,
            Optional(
                self.identity_error
                    .as_ref()
                    .map(|e| e.to_string())
                    .as_deref()
                    .map(ascii)
            ),
        )?;
        array(out, &self.observations, |out, row| {
            out.push('{');
            source(out, row.source, row.field_row_ordinal)?;
            write!(
                out,
                concat!(
                    r#","checkpoint_index":{},"round_number":{},"player_state_ref":{},"#,
                    r#""region_ref":{},"kind":"{:?}","callout_leaf":{}}}"#,
                ),
                Optional(row.checkpoint_index),
                Optional(row.round_number),
                Optional(row.player_state_ref),
                row.region_ref,
                row.kind,
                Optional(row.callout_leaf.as_deref().and_then(public_leaf).map(ascii)),
            )
        })?;
        out.push_str(r#","transitions":"#);
        array(out, &self.transitions, |out, t| {
            write!(
                out,
                concat!(
                    r#"{{"previous_index":{},"next_index":{},"previous_region_ref":{},"#,
                    r#""next_region_ref":{},"player_state_ref":{},"round_number":{},"#,
                    r#""packet_id":{},"time_ms":{}}}"#,
                ),
                t.previous_index,
                t.next_index,
                t.previous_region_ref,
                t.next_region_ref,
                t.player_state_ref,
                t.round_number,
                t.packet_id,
                t.time_ms,
            )
        })?;
        out.push_str("}\n");
        Ok(())
    }
}
