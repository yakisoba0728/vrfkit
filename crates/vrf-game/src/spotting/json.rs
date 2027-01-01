#![forbid(unsafe_code)]

use super::SpottingReport;
use std::fmt::{self, Display, Write};
use vrf_base::json::{Optional, ascii};

struct Point([f64; 3]);

impl Display for Point {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [x, y, z] = self.0;
        if self.0.into_iter().all(f64::is_finite) {
            write!(f, "[{x},{y},{z}]")
        } else {
            f.write_str("null")
        }
    }
}

impl SpottingReport {
    /// Compact ASCII JSON, terminated by LF. No metadata or roster is included.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out).expect("writing to String");
        out
    }

    fn write_json(&self, out: &mut String) -> fmt::Result {
        let s = &self.summary;
        write!(
            out,
            concat!(
                r#"{{"summary":{{"snapshot_count":{},"pulse_count":{},"rounds_with_spots":{},"#,
                r#""resolved_subjects":{},"resolved_owners":{}}},"rounds":["#,
            ),
            s.snapshot_count,
            s.pulse_count,
            s.rounds_with_spots,
            s.resolved_subjects,
            s.resolved_owners,
        )?;
        for (i, r) in self.rounds.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            write!(
                out,
                concat!(
                    r#"{{"round_number":{},"start_ms":{},"snapshot_count":{},"pulse_count":{},"#,
                    r#""first_spot_ms":{},"first_snapshot_index":{},"first_pulse_ms":{}}}"#,
                ),
                r.round_number,
                r.start_ms,
                r.snapshot_count,
                r.pulse_count,
                Optional(r.first_spot_ms),
                Optional(r.first_snapshot_index),
                Optional(r.first_pulse_ms),
            )?;
        }
        out.push_str(r#"],"snapshots":["#);
        for (i, e) in self.snapshots.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            write!(
                out,
                concat!(
                    r#"{{"round_number":{},"time_ms":{},"packet_id":{},"field_row_ordinal":{},"#,
                    r#""subject_actor_guid":{},"subject_player":{},"snapshot_location":{},"#,
                    r#""snapshot_facing":{},"facing_vector":{}}}"#,
                ),
                Optional(e.round_number),
                e.time_ms,
                e.packet_id,
                e.field_row_ordinal,
                e.subject_actor_guid,
                Optional(e.subject_player),
                Optional(e.snapshot_location.map(Point)),
                Optional(e.snapshot_facing.filter(|v| v.is_finite())),
                Point(e.facing_vector),
            )?;
        }
        out.push_str(r#"],"pulses":["#);
        for (i, e) in self.pulses.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            write!(
                out,
                concat!(
                    r#"{{"round_number":{},"time_ms":{},"packet_id":{},"field_row_ordinal":{},"#,
                    r#""source_actor_guid":{},"source_class":{},"owner_player":{},"#,
                    r#""pulsate":{},"location":{}}}"#,
                ),
                Optional(e.round_number),
                e.time_ms,
                e.packet_id,
                e.field_row_ordinal,
                e.source_actor_guid,
                ascii(e.source_class),
                Optional(e.owner_player),
                Optional(e.pulsate),
                Optional(e.location.map(Point)),
            )?;
        }
        out.push_str("]}\n");
        Ok(())
    }
}
