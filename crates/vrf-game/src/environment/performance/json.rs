#![forbid(unsafe_code)]

use super::{History, Reading, Stats};
use crate::regions::json::{array, source};
use std::fmt::{self, Display, Write};
use vrf_base::json::{Optional, finite, finite64};

fn stats<T: Copy + Display + Into<f64>>(out: &mut String, s: &Stats<T>) -> fmt::Result {
    let number = |v: T| Optional(v.into().is_finite().then_some(v));
    write!(
        out,
        r#"{{"sample_count":{},"min":{},"median":{},"p95":{},"max":{}}}"#,
        s.sample_count,
        number(s.min),
        finite64(s.median),
        number(s.p95),
        number(s.max),
    )
}

impl History {
    /// Compact ASCII JSON with one unit-specific measurement per observation.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out).expect("writing to String");
        out
    }

    fn write_json(&self, out: &mut String) -> fmt::Result {
        write!(out, r#"{{"refused":{},"players":"#, self.refused)?;
        array(out, &self.players, |out, row| {
            write!(
                out,
                r#"{{"player_state_ref":{},"raw_ping":"#,
                row.player_state_ref
            )?;
            stats(out, &row.raw_ping)?;
            out.write_char('}')
        })?;
        out.push_str(r#","server_frame_time_ms":"#);
        if let Some(s) = &self.server_frame_time_ms {
            stats(out, s)?;
        } else {
            out.push_str("null");
        }
        out.push_str(r#","observations":"#);
        array(out, &self.observations, |out, row| {
            out.push('{');
            source(out, row.source, row.field_row_ordinal)?;
            write!(
                out,
                r#","checkpoint_index":{},"#,
                Optional(row.checkpoint_index)
            )?;
            match row.reading {
                Reading::Ping {
                    player_state_ref,
                    raw,
                } => write!(
                    out,
                    r#""player_state_ref":{player_state_ref},"raw_ping":{raw}"#
                )?,
                Reading::ServerFrameTimeMs(ms) => {
                    write!(out, r#""server_frame_time_ms":{}"#, finite(ms))?
                }
                Reading::NetServerMaxTickRate(rate) => {
                    write!(out, r#""net_server_max_tick_rate":{rate}"#)?
                }
                Reading::FixedMoveTimeStepsPerSecond(rate) => {
                    write!(out, r#""fixed_move_time_steps_per_second":{rate}"#)?
                }
                Reading::PerformanceInstabilityTrackingEnabled(enabled) => write!(
                    out,
                    r#""performance_instability_tracking_enabled":{enabled}"#
                )?,
            }
            out.write_char('}')
        })?;
        out.push_str("}\n");
        Ok(())
    }
}
