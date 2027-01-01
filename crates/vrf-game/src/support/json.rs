#![forbid(unsafe_code)]

use crate::RecordProvenance;
use std::fmt::{self, Write};
use vrf_base::json::Optional;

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
