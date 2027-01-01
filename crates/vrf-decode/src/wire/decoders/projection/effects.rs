#![forbid(unsafe_code)]

//! The retained envelope and the recovered call have separate physical
//! rows. Only the envelope carries the outer handle and payload length.

use super::{Json, Projection};
use crate::{
    fastarray::Header,
    gameplay_effects,
    wire::{ActiveGameplayEffect, GameplayEffectSource as Source, Value, gameplay},
};
use std::fmt::{self, Write};
use vrf_base::{
    Cursor,
    json::{Optional, verbatim},
};
use vrf_records::{FieldRecord, FieldValue};

impl Projection<'_> {
    pub fn gameplay_effect(
        self,
        row: &FieldRecord,
        envelope: Option<Cursor<'_>>,
        actor_class: Option<&str>,
    ) -> Option<FieldValue> {
        let name = row.field_name.as_deref()?;
        let original = Source::retained(&row.group_path, name, row.handle);
        let source = if original {
            Source::AbilitiesAndBuffs
        } else {
            Source::identify(&row.group_path, name)?
        };
        let Value::GameplayEffects { delta, .. } = gameplay::decode(
            self.catalog,
            self.schema,
            row,
            source,
            envelope,
            actor_class,
        )
        .ok()?
        else {
            return None;
        };
        let wrapped = if row.handle == 1 {
            None
        } else {
            let r = Cursor::with_bit_len(row.raw_bits.as_deref()?, row.bit_count.into()).ok()?;
            Some(gameplay_effects::class_net_cache_body(r).ok()?.remaining())
        };
        Json::render(|out| {
            if let Some(bits) = wrapped {
                write!(out, r#"{{"handle":1,"payload_bits":{bits},"delta":"#)?;
            }
            out.delta(
                &delta.header,
                &delta.deleted_replication_ids,
                &delta.changed_items,
                Json::item,
            )?;
            if wrapped.is_some() {
                out.write_char('}')?;
            }
            Ok(())
        })
    }
}

impl Json {
    pub(super) fn delta<T>(
        &mut self,
        header: &Header,
        removed: &[i32],
        changed: &[T],
        item: impl FnMut(&mut Self, &T) -> fmt::Result,
    ) -> fmt::Result {
        write!(
            self,
            r#"{{"array_replication_key":{},"base_replication_key":{},"deleted_replication_ids":"#,
            header.array_replication_key, header.base_replication_key
        )?;
        self.list(removed, |s, id| write!(s, "{id}"))?;
        self.write_str(r#","changed_items":"#)?;
        self.list(changed, item)?;
        self.write_char('}')
    }

    fn item(&mut self, v: &ActiveGameplayEffect) -> fmt::Result {
        write!(
            self,
            r#"{{"replication_id":{},"definition_net_guid":{},"modified_attributes":"#,
            v.replication_id, v.definition_net_guid
        )?;
        self.list(&v.modified_attributes, |s, a| {
            write!(
                s,
                r#"{{"name":{},"owner_net_guid":{},"total_magnitude":{:?}}}"#,
                verbatim(&a.name),
                a.owner_net_guid,
                f64::from(a.total_magnitude)
            )
        })?;
        write!(
            self,
            r#","duration":{:?},"period":{:?},"chance_to_apply_to_target":{:?},"evaluated_magnitudes":"#,
            f64::from(v.duration),
            f64::from(v.period),
            f64::from(v.chance_to_apply_to_target)
        )?;
        self.list(&v.evaluated_magnitudes, |s, &x| {
            write!(s, "{:?}", f64::from(x))
        })?;
        let c = v.context;
        write!(
            self,
            r#","stack_count":{},"context":{{"source_net_guid":{},"causer_net_guid":{},"extra_word":{},"associated_net_guid":{}}}"#,
            v.stack_count,
            Optional(c.source_net_guid),
            Optional(c.causer_net_guid),
            Optional(c.extra_word),
            Optional(c.associated_net_guid)
        )?;
        write!(
            self,
            r#","level":{:?},"start_server_world_time":{:?}}}"#,
            f64::from(v.level),
            f64::from(v.start_server_world_time)
        )
    }
}
