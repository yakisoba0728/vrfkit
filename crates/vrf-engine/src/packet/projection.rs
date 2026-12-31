#![forbid(unsafe_code)]

//! Materialize checked companions for the field tables. The visitor and
//! diagnostic paths keep their independent capture and refusal semantics.

use super::{Decoder, Limit, PACKET_LIMIT, plans::Function};
use vrf_base::{BitSpan, Cursor};
use vrf_decode::wire::{ACTIVE_GAMEPLAY_EFFECTS, INPUT_RPC, combat, projection::Projection};
use vrf_records::{FieldValue, Registry};

impl Decoder<'_> {
    fn install(&mut self, index: usize, value: FieldValue) {
        let row = &mut self.buffers.fields[index];
        if !row.value.is_none() || self.refusal.is_some() {
            return;
        }
        if let Some(text) = value.as_str() {
            let requested = self.packet_bytes.saturating_add(text.len());
            if requested > PACKET_LIMIT {
                self.refusal = Some(Limit::FieldBytes(requested));
                return;
            }
            self.packet_bytes = requested;
        }
        row.value = value;
    }

    // Run after the context-dependent property, call and window readers.
    // Only this event's new rows still have the correct live actor binding.
    pub(super) fn project_combat(&mut self, registry: &Registry, first: usize) {
        for i in first..self.buffers.fields.len() {
            if !self.buffers.fields[i].value.is_none() {
                continue;
            }
            let class = combat::needs_actor_class(&self.buffers.fields[i])
                .then(|| self.actor_class(registry))
                .flatten();
            let row = &self.buffers.fields[i];
            if let Some(value) = combat::project(
                self.catalog,
                registry.packet_schema(),
                row,
                class.as_deref(),
            ) {
                self.install(i, value);
                if self.refusal.is_some() {
                    break;
                }
            }
        }
    }

    pub(super) fn project_property(&mut self, registry: &Registry, start: usize) {
        let fields = &self.buffers.fields;
        let row = fields.last().expect("emitted property");
        if !row.value.is_none() {
            return;
        }
        let projection = Projection::new(self.catalog, registry.packet_schema());
        match row.field_name.as_deref() {
            Some("D") if start >= self.stamp.block_start + 3 => {
                if let Some(id) = projection.asset(&fields[start - 3..]) {
                    for (offset, word) in id.0.into_iter().enumerate() {
                        self.install(start - 3 + offset, FieldValue::I64(word.into()));
                    }
                }
            }
            None if row.group_path.as_ref() == "PatchVolume" => {
                self.project_window(registry, None);
            }
            Some(
                "Rounds"
                | "AbilityCastsThisRound"
                | "AllPlayersObfuscatedPlayerInformation"
                | "ServerActiveEffects"
                | "SelectedV2",
            ) => {
                if let Some(values) = projection.array(&fields[start..]) {
                    for (index, value) in values {
                        self.install(start + index, value);
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn project_call(
        &mut self,
        registry: &Registry,
        start: usize,
        plan: &Function,
        payload: BitSpan<'_>,
    ) {
        let projection = Projection::new(self.catalog, registry.packet_schema());
        let rows = &self.buffers.fields[start..];
        match plan.name.as_deref() {
            Some(INPUT_RPC) => {
                let group = plan.resolved.then_some(plan.path.as_ref());
                if let Some(value) = projection.input(rows, group, payload.cursor()) {
                    self.install(start + 1, value);
                }
            }
            // The generic RPC walk may emit a partial argument prefix
            // before preserving the complete FastArray as its final row.
            Some(ACTIVE_GAMEPLAY_EFFECTS)
                if rows.last().is_some_and(|row| {
                    row.field_name.as_deref() == Some(ACTIVE_GAMEPLAY_EFFECTS)
                        && row.raw_bits.as_deref().is_some_and(|raw| {
                            payload
                                .cursor()
                                .matches_remaining(raw, row.bit_count.into())
                        })
                }) =>
            {
                self.project_window(registry, None);
            }
            _ => {}
        }
    }

    pub(super) fn project_window(&mut self, registry: &Registry, envelope: Option<Cursor<'_>>) {
        let patch = self.binding.path.as_ref() == "PatchVolume";
        let class = if patch || self.binding.path.as_ref() == "AbilitySystemComp" {
            self.actor_class(registry)
        } else {
            None
        };
        let projection = Projection::new(self.catalog, registry.packet_schema());
        let fields = &self.buffers.fields;
        let row = fields.last().expect("emitted window");
        let value = if patch {
            projection.patch_volume(row, class.as_deref())
        } else {
            projection.gameplay_effect(row, envelope, class.as_deref())
        };
        if let Some(value) = value {
            self.install(fields.len() - 1, value);
        }
    }
}
