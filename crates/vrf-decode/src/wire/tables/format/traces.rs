#![forbid(unsafe_code)]

//! Preserve compressed hit coordinates, optional overrides and sparse
//! ground-volume changes. A missing list is distinct from a list clear.

use super::{Output, Text};
use crate::{
    hit_result::HitResult,
    reflection::{Fragment, GroundEntry},
};
use std::fmt::{self, Display, Write};
use vrf_base::json::{Optional, verbatim};
use vrf_records::FieldValue;

impl Output<'_> {
    pub(in crate::wire::tables) fn hit(&mut self, hit: &HitResult) -> Option<FieldValue> {
        self.text(|out| {
            write!(
                out,
                r#"{{"flags":{},"trace_fraction":{},"location":"#,
                hit.flags, hit.trace_fraction
            )?;
            out.numbers(&hit.location)?;
            out.write_str(r#","normal":"#)?;
            out.numbers(&hit.normal)?;
            out.write_str(r#","impact_point":"#)?;
            out.optional_numbers(hit.impact_point.as_ref().map(<[_; 3]>::as_slice))?;
            out.write_str(r#","impact_normal":"#)?;
            out.optional_numbers(hit.impact_normal.as_ref().map(<[_; 3]>::as_slice))?;
            out.write_str(r#","trace_start":"#)?;
            out.numbers(&hit.trace_start)?;
            out.write_str(r#","trace_end":"#)?;
            out.numbers(&hit.trace_end)?;
            write!(
                out,
                concat!(
                    r#","penetration_depth":{},"item":{},"physical_material_net_guid":{}"#,
                    r#","actor_net_guid":{},"component_net_guid":{},"bone_name":{}"#,
                    r#","face_index":{},"element_index":{}}}"#,
                ),
                Optional(hit.penetration_depth),
                Optional(hit.item),
                hit.physical_material_net_guid,
                hit.actor_net_guid,
                hit.component_net_guid,
                Optional(hit.bone_name.as_deref().map(verbatim)),
                Optional(hit.face_index),
                hit.element_index,
            )
        })
    }

    pub(in crate::wire::tables) fn ground(
        &mut self,
        entries: &[GroundEntry],
    ) -> Option<FieldValue> {
        self.text(|out| {
            out.list(entries, |out, e| {
                write!(
                    out,
                    r#"{{"array_replication_key":{},"base_replication_key":{},"deleted":"#,
                    e.header.array_replication_key, e.header.base_replication_key,
                )?;
                out.numbers(&e.deleted)?;
                out.write_str(r#","changes":"#)?;
                out.list(&e.changes, Text::fragment)?;
                out.write_char('}')
            })
        })
    }
}

impl Text<'_> {
    fn numbers<T: Display>(&mut self, list: &[T]) -> fmt::Result {
        self.list(list, |out, x| write!(out, "{x}"))
    }

    fn optional_numbers<T: Display>(&mut self, list: Option<&[T]>) -> fmt::Result {
        match list {
            Some(items) => self.numbers(items),
            None => self.write_str("null"),
        }
    }

    fn fragment(&mut self, v: &Fragment) -> fmt::Result {
        write!(
            self,
            r#"{{"replication_id":{},"id":{},"active":{},"status":{},"segments":"#,
            v.replication_id,
            Optional(v.id),
            Optional(v.active),
            Optional(v.status)
        )?;
        match &v.segments {
            Some(segments) => self.list(segments, |out, pair| out.numbers(pair))?,
            None => self.write_str("null")?,
        }
        self.write_str(r#","points":"#)?;
        match &v.points {
            Some(points) => self.list(points, |out, p| out.vector(*p))?,
            None => self.write_str("null")?,
        }
        self.write_str(r#","ceilings":"#)?;
        self.optional_numbers(v.ceilings.as_deref())?;
        self.write_str(r#","distances":"#)?;
        self.optional_numbers(v.distances.as_deref())?;
        write!(
            self,
            concat!(
                r#","junctions_cleared":{},"grid_x":{},"grid_y":{}"#,
                r#","travel_distance":{},"ceiling":{},"floor":{}}}"#,
            ),
            v.junctions_cleared,
            Optional(v.grid_x),
            Optional(v.grid_y),
            Optional(v.travel_distance),
            Optional(v.ceiling),
            Optional(v.floor)
        )
    }
}
