#![forbid(unsafe_code)]

//! A tail is a bounded subwindow of the property block. Only a complete
//! single-call envelope from the measured component can replace the raw row.

use super::{Decoder, FAILURE_LINES, Field, Mode, Raw};
use vrf_base::{BitSpan, Cursor};
use vrf_data::{GameplayEffectSource, Route};
use vrf_decode::{
    cnc::decode_cnc_reader,
    wire::{
        ABILITIES_AND_BUFFS_COMPONENT, CHAINED_CNC_H1_FIELD_NAME,
        UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME,
    },
};
use vrf_net::{BlockDecision, StreamFailure, StreamFailureCause as Cause};
use vrf_records::{Registry, UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME};

const COMPONENT_WIDTH: u32 = 34;

fn chained_body(payload: BitSpan<'_>) -> Option<BitSpan<'_>> {
    let calls = decode_cnc_reader(payload.cursor(), COMPONENT_WIDTH)?;
    let [call] = calls.as_slice() else {
        return None;
    };
    let body = payload
        .slice(call.payload_offset, call.payload_bits.into())
        .ok()?;
    (call.handle == 1 && body.cursor().read_bit().ok()?).then_some(body)
}

impl Decoder<'_> {
    fn effect_update(&mut self, registry: &Registry, envelope: Option<Cursor<'_>>) {
        if self.mode == Mode::Tables && self.refusal.is_none() {
            self.project_window(registry, envelope);
            return;
        }
        if self.refusal.is_some()
            || !self
                .buffers
                .capture
                .as_ref()
                .is_some_and(|capture| capture.routes().contains(Route::GameplayEffects))
        {
            return;
        }
        let Some(source) = self.buffers.fields.last().and_then(|row| {
            GameplayEffectSource::identify(&row.group_path, row.field_name.as_deref()?)
        }) else {
            return;
        };
        let class = source.trap_class().and_then(|_| self.actor_class(registry));
        if let Some(capture) = &mut self.buffers.capture {
            capture.gameplay_effect(
                registry,
                &self.buffers.fields,
                source,
                envelope,
                class.as_deref(),
            );
        }
    }

    pub(super) fn tail<const FRAMING: bool>(
        &mut self,
        registry: &Registry,
        payload: BitSpan<'_>,
    ) -> BlockDecision {
        if payload.bit_len() == 0 {
            return BlockDecision::TailUnpreserved {
                cause: Cause::ReadError,
            };
        }
        let direct = self
            .stamp
            .object
            .and_then(|id| registry.get_path_by_guid(id));
        let body = direct
            .filter(|s| *s == ABILITIES_AND_BUFFS_COMPONENT)
            .and_then(|_| chained_body(payload));
        if !FRAMING {
            let (handle, name, window) = match body {
                Some(body) => {
                    self.stats.rpcs_emitted += 1;
                    self.stats.cnc_rpcs_emitted += 1;
                    self.stats.rep_layout_cnc_tails_decoded += 1;
                    (1, CHAINED_CNC_H1_FIELD_NAME, body)
                }
                None => {
                    self.stats.rep_layout_cnc_tails_preserved += 1;
                    (0, UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME, payload)
                }
            };
            let raw = if self.mode.rows() {
                self.buffers.pool.copy(window)
            } else {
                None
            };
            self.emit(|names| Field {
                handle,
                name: Some(names.get(name)),
                bits: window.bit_len() as u32,
                raw,
                ..Field::default()
            });
            self.effect_update(registry, body.map(|_| payload.cursor()));
        }
        if body.is_some() {
            BlockDecision::TailDecoded { rpc_count: 1 }
        } else {
            BlockDecision::TailPreserved {
                cause: Cause::UnverifiedRepLayoutTail,
            }
        }
    }

    #[cold]
    pub(super) fn failure<const FRAMING: bool>(
        &mut self,
        registry: &Registry,
        failure: &StreamFailure,
        payload: BitSpan<'_>,
    ) {
        if (FRAMING || self.mode == Mode::Records) && self.lines.len() < FAILURE_LINES {
            if FRAMING {
                if let Some(key) = self.pending_block.take() {
                    self.binding = self
                        .resolver
                        .resolve(registry, &mut self.names, key, Clone::clone)
                        .0;
                }
            }
            self.lines.push(format!(
                "{:?} actor={} bits={} function_count={} consumed={} skipped={} group={}",
                failure.kind,
                failure.actor_net_guid.0,
                failure.bit_count,
                failure.function_count,
                failure.consumed_bits,
                failure.remaining_bits,
                self.binding.path,
            ));
        }
        if FRAMING {
            return;
        }
        if let Some(aggregate) = &mut self.failures {
            aggregate.record(failure, &self.binding.path, payload);
        }
        if failure.cause != Cause::UnresolvedFunctionCount {
            return;
        }
        // A preserved block keeps the entire decoded byte envelope, including
        // high padding bits. Child rows carry only their own payload bits.
        self.emit(|names| Field {
            handle: u32::MAX,
            name: Some(names.get(UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME)),
            bits: failure.bit_count,
            raw: Some(Raw::from_slice(payload.data())),
            ..Field::default()
        });
        self.effect_update(registry, None);
        if self.binding.path.as_ref() == ABILITIES_AND_BUFFS_COMPONENT {
            self.recover_component(registry, payload);
        }
    }

    fn recover_component(&mut self, registry: &Registry, payload: BitSpan<'_>) {
        self.stats.cnc_bruteforce_payloads_attempted += 1;
        let Some(calls) = decode_cnc_reader(payload.cursor(), COMPONENT_WIDTH) else {
            self.stats.cnc_bruteforce_payloads_unwalked += 1;
            return;
        };
        for call in calls {
            let raw = if self.mode.rows() {
                let window = payload
                    .slice(call.payload_offset, call.payload_bits.into())
                    .expect("framing checked each call");
                Some(self.buffers.pool.copy(window).unwrap_or_default())
            } else {
                None
            };
            self.emit(|names| Field {
                handle: call.handle,
                name: Some(names.format(format_args!("_cnc_h{}", call.handle))),
                bits: call.payload_bits,
                raw,
                ..Field::default()
            });
            if call.handle == 1 {
                self.effect_update(registry, Some(payload.cursor()));
            }
            self.stats.cnc_rpcs_emitted += 1;
        }
    }
}
