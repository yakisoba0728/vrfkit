#![forbid(unsafe_code)]

use super::{History, HitResult, public_bone};
use crate::support::json::{array, source};
use std::fmt::{self, Display, Write};
use vrf_base::json::{Optional, ascii, finite};

struct Point<T>([T; 3]);

impl<T: Display> Display for Point<T> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [x, y, z] = &self.0;
        write!(out, "[{x},{y},{z}]")
    }
}

fn hit(out: &mut String, h: &HitResult) -> fmt::Result {
    let bone = h.bone_name.as_deref().filter(|name| public_bone(name));
    write!(
        out,
        concat!(
            r#"{{"flags":{},"trace_fraction":{},"location":{},"normal":{},"#,
            r#""impact_point":{},"impact_normal":{},"trace_start":{},"trace_end":{},"#,
            r#""penetration_depth":{},"item":{},"physical_material_net_guid":{},"#,
            r#""actor_net_guid":{},"component_net_guid":{},"bone_name":{},"#,
            r#""face_index":{},"element_index":{}}}"#,
        ),
        h.flags,
        finite(h.trace_fraction),
        Point(h.location),
        Point(h.normal),
        Point(h.impact_point()),
        Point(h.impact_normal()),
        Point(h.trace_start),
        Point(h.trace_end),
        Optional(h.penetration_depth.map(finite)),
        Optional(h.item),
        h.physical_material_net_guid,
        h.actor_net_guid,
        h.component_net_guid,
        Optional(bone.map(ascii)),
        Optional(h.face_index),
        h.element_index,
    )
}

impl History {
    /// Compact ASCII JSON with expanded impact coordinates and the original
    /// flags, so an omitted override is still distinguishable.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out).expect("writing to String");
        out
    }

    fn write_json(&self, out: &mut String) -> fmt::Result {
        write!(
            out,
            r#"{{"refused":{},"identity_error":{},"impacts":"#,
            self.refused,
            Optional(
                self.identity_error
                    .as_ref()
                    .map(|e| e.to_string())
                    .as_deref()
                    .map(ascii)
            ),
        )?;
        array(out, &self.impacts, |out, row| {
            out.push('{');
            source(out, row.source, row.field_row_ordinal)?;
            write!(
                out,
                concat!(
                    r#","round_number":{},"attacker_player_state_ref":{},"#,
                    r#""victim_player_state_ref":{},"was_backstab":{},"bone_present":{},"hit":"#,
                ),
                Optional(row.round_number),
                Optional(row.attacker_player_state_ref),
                Optional(row.victim_player_state_ref),
                Optional(row.was_backstab),
                row.bone_present,
            )?;
            hit(out, &row.hit)?;
            out.write_char('}')
        })?;
        out.push_str("}\n");
        Ok(())
    }
}
