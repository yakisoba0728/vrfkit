#![forbid(unsafe_code)]

//! Bounded RPC envelopes, including movement batches. The outer row handle
//! always identifies the function. A parameter's own slot is used to resolve
//! its name, checksum, overlay and optional capture.

use super::{Decoder, Field, Mode, plans::Function};
use std::sync::Arc;
use vrf_base::{BitSpan, Cursor, Fault};
use vrf_decode::{MovementMode, RpcDecodeReport, movement, validate_overlay_resolved};
use vrf_records::{FieldRecord, FieldValue, MovementSource, NetFieldExportGroup, Registry};

pub(super) struct Invocation<'a> {
    pub function: &'a Arc<str>,
    pub handle: u32,
    pub group: &'a Arc<str>,
    pub generation: (u64, u64),
    pub declaration: Option<&'a NetFieldExportGroup>,
}

fn argument<'a>(cursor: &mut Cursor<'a>) -> Result<Option<(u32, BitSpan<'a>)>, Fault> {
    if cursor.remaining() <= 1 {
        return Ok(None);
    }
    match cursor.read_packed_field_header()? {
        None => Ok(None),
        Some((slot, bits)) => Ok(Some((slot, cursor.take(bits.into())?))),
    }
}

/// Whether a retained RPC envelope can follow complete parameters of the
/// same invocation. Missing or inconsistent bytes leave that possible.
pub fn may_follow_rpc_params(row: &FieldRecord) -> bool {
    let Some(raw) = &row.raw_bits else {
        return row.bit_count != 0;
    };
    let Ok(mut cursor) = Cursor::with_bit_len(raw, row.bit_count.into()) else {
        return true;
    };
    cursor.read_bit().is_ok() && matches!(argument(&mut cursor), Ok(Some(_)))
}

impl Decoder<'_> {
    pub(super) fn rpc(&mut self, registry: &Registry, handle: u32, payload: BitSpan<'_>) {
        let index = self.stamp.rpc_index;
        self.stamp.rpc_index += 1;
        let start = self.buffers.fields.len();
        let plan = self
            .plans
            .function(&mut self.names, registry, &self.binding, handle);
        let mut call = self.buffers.capture.as_ref().and_then(|capture| {
            capture.capture_call(
                &self.binding.path,
                handle,
                plan.name.as_deref(),
                &payload.cursor(),
            )
        });
        if call.as_ref().is_some_and(|c| c.needs_actor_class()) {
            let class = self.actor_class(registry);
            call = call.map(|c| c.with_actor_class(class));
        }
        // An empty call always has a marker. A movement call has a marker
        // even on success, with raw bytes only for incomplete coverage.
        let marker = if payload.is_empty() {
            Some(false)
        } else if plan.movement {
            Some(self.move_batch(registry, handle, index, plan.crc, payload))
        } else if let Some(name) = &plan.name {
            self.needs_envelope(registry, handle, name, &plan, payload)
                .then_some(true)
        } else {
            Some(true)
        };
        if let Some(keep) = marker {
            let raw = if keep && self.mode.rows() {
                self.buffers.pool.copy(payload)
            } else {
                None
            };
            self.emit(|_| Field {
                handle,
                name: plan.name.clone(),
                bits: payload.bit_len() as u32,
                raw,
                ..Field::default()
            });
        }
        if self.mode == Mode::Tables && self.refusal.is_none() {
            self.project_call(registry, start, &plan, payload);
        }
        if let (Some(captured), Some(capture), None) =
            (call, &mut self.buffers.capture, &self.refusal)
        {
            capture.call(
                registry,
                &self.buffers.fields,
                start,
                plan.resolved.then_some(plan.path.as_ref()),
                captured,
            );
        }
        self.stats.rpcs_emitted += 1;
    }

    fn valid_movement(&mut self, registry: &Registry) -> bool {
        let stamp = registry.declaration_generation();
        if let Some((seen, valid)) = self.movement_declaration {
            if stamp == seen {
                return valid;
            }
        }
        let valid = movement::parameters_match(registry.packet_schema());
        self.movement_declaration = Some((stamp, valid));
        valid
    }

    fn move_batch(
        &mut self,
        registry: &Registry,
        handle: u32,
        index: u32,
        crc: Option<u32>,
        payload: BitSpan<'_>,
    ) -> bool {
        let valid = crc == Some(movement::RPC_CRC) && self.valid_movement(registry);
        #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
        if let Some(queue) = &mut self.movement_queue {
            debug_assert!(matches!(self.mode, Mode::Diagnostics(_)));
            queue.push(payload, valid);
            // Count-only markers never retain raw bytes.
            return false;
        }
        if !valid {
            self.stats.movement_mismatch();
            return true;
        }
        let stamp = &self.stamp;
        let buffers = &mut self.buffers;
        let report = if buffers.movement_mode == MovementMode::Counts {
            movement::count(payload)
        } else if self.mode == Mode::Tables {
            // Tables do not expose the per-move provenance or wire planes.
            RpcDecodeReport::decode(&mut payload.cursor(), |mv, _| {
                buffers
                    .movement
                    .push(mv.record(stamp.time_ms, stamp.packet));
            })
        } else {
            let source = stamp.context.and_then(|ctx| {
                Some(MovementSource {
                    initial_packet_id: ctx.initial_packet_id.try_into().ok()?,
                    completion_packet_id: ctx.completion_packet_id.try_into().ok()?,
                    channel_index: stamp.channel,
                    actor_net_guid: stamp.actor,
                    object_net_guid: stamp.object,
                    bunch_index: ctx.bunch_index,
                    block_index: ctx.block_index,
                    rpc_index: index,
                    rpc_handle: handle,
                })
            });
            movement::decode(payload, buffers.movement_mode, |mv, position, wire| {
                buffers
                    .movement
                    .push(mv.record(stamp.time_ms, stamp.packet));
                buffers.provenance.push(position.provenance(source));
                if let Some(raw) = wire {
                    buffers.wire.push(raw);
                }
            })
        };
        let count = u64::from(report.counts.total_moves);
        buffers.moves += count;
        self.moves += count;
        self.stats.movement(&report);
        report.requires_raw()
    }

    /// Preserve the whole envelope alongside any good prefix when the
    /// parameter grammar cannot explain every bit except a single pad bit.
    fn needs_envelope(
        &mut self,
        registry: &Registry,
        handle: u32,
        function: &Arc<str>,
        plan: &Function,
        payload: BitSpan<'_>,
    ) -> bool {
        let mut cursor = payload.cursor();
        if cursor.read_bit().is_err() {
            return true;
        }
        self.stats.rpc_param_walks += 1;
        let invocation = Invocation {
            handle,
            function,
            group: &plan.path,
            generation: registry.declaration_generation(),
            declaration: plan.index.map(|i| &registry.groups()[i]),
        };
        let mut empty = true;
        loop {
            match argument(&mut cursor) {
                Ok(Some((slot, window))) => {
                    self.parameter(registry, &invocation, slot, window);
                    if self.refusal.is_some() {
                        return false;
                    }
                    empty = false;
                }
                Ok(None) if cursor.remaining() <= 1 => return empty,
                Ok(None) => {
                    self.stats.rpc_suffix_bits_dropped = self
                        .stats
                        .rpc_suffix_bits_dropped
                        .saturating_add(cursor.remaining());
                    return true;
                }
                Err(_) => {
                    self.stats.truncated_rpcs += 1;
                    return true;
                }
            }
        }
    }

    fn parameter(
        &mut self,
        registry: &Registry,
        call: &Invocation<'_>,
        slot: u32,
        payload: BitSpan<'_>,
    ) {
        let plan = self
            .plans
            .argument(&mut self.names, self.catalog, call, slot);
        let group = call.group;
        let bits = payload.bit_len() as u32;
        if !self.mode.rows() && (plan.effect.is_none() || !plan.overlay.is_typed()) {
            validate_overlay_resolved(
                plan.overlay,
                group,
                plan.name(),
                payload.cursor(),
                bits,
                &mut self.stats.overlay,
            );
            if let Some(kind) = plan.effect.filter(|_| bits != 0) {
                self.stats.effect(
                    self.effects.check(kind, payload),
                    group,
                    &plan.qualified,
                    bits,
                );
            }
            if let Some(children) = plan.children {
                let qualified = plan.qualified.clone();
                self.with_array_bytes(payload, |d, bytes| {
                    d.argument_rows(call, slot, children, &qualified, bytes, bits);
                });
            }
            self.stats.fields_emitted += 1;
            return;
        }
        let raw = self.buffers.pool.copy(payload);
        let mut value = self
            .stats
            .overlay
            .apply_with_buffer(plan.overlay, group, plan.name(), payload, |n| {
                self.buffers.pool.text(n)
            })
            .unwrap_or_default();
        let crc = plan.crc;
        let qualified = plan.qualified.clone();
        if let Some(bytes) = raw.as_deref() {
            if let Some(kind) = plan.effect.filter(|_| value == FieldValue::None) {
                let result = self
                    .effects
                    .render(&mut self.buffers.pool, kind, bytes, bits);
                if let Some(text) = self.stats.effect(result, group, &qualified, bits) {
                    value = FieldValue::Str(text);
                }
            }
            if let Some(children) = plan.children {
                self.argument_rows(call, slot, children, &qualified, bytes, bits);
            }
        }
        self.emit(|_| Field {
            handle: call.handle,
            name: Some(qualified),
            crc,
            bits,
            raw,
            value,
        });
        if let (Some(capture), None) = (&mut self.buffers.capture, &self.refusal) {
            capture.rpc(registry, &self.buffers.fields, group, slot);
        }
    }
}
