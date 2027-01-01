#![forbid(unsafe_code)]

use super::{History, public_leaf};
use crate::support::json::{array, source};
use std::fmt::{self, Write};
use vrf_base::json::{Optional, ascii};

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
