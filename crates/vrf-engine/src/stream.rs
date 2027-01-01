#![forbid(unsafe_code)]

//! One replication namespace. The frame parser can still report a structural
//! fault after a packet callback failed. Keep the two outcomes separate.

use crate::packet::{Decoder, Framing, Limit, Mode};
use crate::walk::{Target, structural};
use crate::{
    CheckpointMetadata, Counts, DecodeStats, FailureAggregate, Fault, FrameSkips, FrameTimeRange,
    NetStats, PlayerIdentity, ReadError, ReadOptions,
};
use vrf_data::{BuildId, Catalog, Scope};
use vrf_decode::OverlayErrorReport;
use vrf_decode::wire::{
    corpus_1311_expansion, corpus_downed_combat, corpus_masks, corpus_match_cosmetics,
    corpus_world_instances, final_combat_abilities, final_economy, final_tail, tables,
};
use vrf_net::{FrameError, ReplicationReader, Transform, walk_demo_frames};
use vrf_records::{ActorRecord, FieldRecord, Registry};

pub(crate) struct Completed {
    pub registry: Registry,
    pub network: NetStats,
    pub packets: u32,
    pub frames: u32,
    pub skips: FrameSkips,
    pub times: Option<FrameTimeRange>,
    pub non_finite: u64,
    pub moves: u64,
    pub partials: u64,
    pub decode: DecodeStats,
    pub wire: Option<Counts>,
    pub lines: Vec<String>,
    pub failures: FailureAggregate,
    pub players: Vec<(u32, PlayerIdentity)>,
}

// These readers share one stream lifetime. A checkpoint must never inherit
// actor bindings or packet ordering from the main stream or another snapshot.
struct TableProjectors {
    fields: tables::Projector,
    economy: final_economy::Projector,
    combat_abilities: final_combat_abilities::Projector,
    world_instances: corpus_world_instances::Projector,
    expansion: corpus_1311_expansion::Projector,
    catalog: Catalog,
}

impl TableProjectors {
    fn new(build: BuildId, scope: Scope) -> Self {
        Self {
            fields: tables::Projector::new(build, scope),
            economy: final_economy::Projector::new(build, scope),
            combat_abilities: final_combat_abilities::Projector::new(build, scope),
            world_instances: corpus_world_instances::Projector::new(build, scope),
            expansion: corpus_1311_expansion::Projector::new(build, scope),
            catalog: Catalog::new(build, scope),
        }
    }

    fn packet(&mut self, registry: &Registry, actors: &[ActorRecord], fields: &mut [FieldRecord]) {
        // Actor opens and closes must reach every stateful reader, even
        // when there is no raw payload left to project in this packet.
        if actors.is_empty()
            && !fields
                .iter()
                .any(|r| r.value.is_none() && r.raw_bits.is_some())
        {
            return;
        }
        self.fields.packet(registry, actors, fields);
        self.economy.packet(registry, actors, fields);
        self.combat_abilities.packet(registry, actors, fields);
        let schema = registry.packet_schema();
        final_tail::project(self.catalog, schema, actors, fields);
        corpus_masks::project(self.catalog, schema, actors, fields);
        self.world_instances.packet(schema, actors, fields);
        corpus_match_cosmetics::project(self.catalog, registry, fields);
        corpus_downed_combat::project(self.catalog, schema, fields);
        self.expansion.packet(schema, actors, fields);
    }
}

pub(crate) struct Stream<'a> {
    flags: u32,
    registry: Registry,
    network: ReplicationReader,
    decoder: Decoder<'a>,
    tables: Option<TableProjectors>,
    packets: u32,
    frames: u32,
    times: Option<FrameTimeRange>,
    non_finite: u64,
    skips: FrameSkips,
}

impl<'a> Stream<'a> {
    pub fn new(
        transform: Transform,
        flags: u32,
        options: ReadOptions,
        mode: Mode,
        registry: Registry,
        checkpoint: Option<&'a CheckpointMetadata>,
        field_offset: u64,
    ) -> Self {
        let build = transform.build();
        Self {
            flags,
            registry,
            network: ReplicationReader::from_transform(transform),
            decoder: Decoder::new(build, options, mode, checkpoint, field_offset),
            tables: (mode == Mode::Tables).then(|| {
                let scope = if checkpoint.is_some() {
                    Scope::Checkpoint
                } else {
                    Scope::Main
                };
                TableProjectors::new(build, scope)
            }),
            packets: 0,
            frames: 0,
            times: None,
            non_finite: 0,
            skips: FrameSkips::default(),
        }
    }

    pub fn seed_overlay_errors(&mut self, previous: OverlayErrorReport) {
        self.decoder.stats.overlay.error_report = previous;
    }

    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    pub fn defer_movements(&mut self, queue: Option<crate::native::movement::Queue>) {
        self.decoder.movement_queue = queue;
    }

    pub fn walk<E>(
        &mut self,
        frames: &[u8],
        target: &mut Target<'_, E>,
    ) -> Result<(), ReadError<E>> {
        if self.decoder.mode == Mode::Framing {
            self.walk_packets::<true, _>(frames, target)
        } else {
            self.walk_packets::<false, _>(frames, target)
        }
    }

    fn walk_packets<const FRAMING: bool, E>(
        &mut self,
        frames: &[u8],
        target: &mut Target<'_, E>,
    ) -> Result<(), ReadError<E>> {
        let mut delivery = Ok(());
        let decoder = &mut self.decoder;
        let walk = walk_demo_frames(frames, self.flags, &mut self.registry, |pkt, registry| {
            if delivery.is_err() {
                return;
            }
            let Ok(id) = i32::try_from(self.packets) else {
                delivery = Err(overflow("packet ID").into());
                return;
            };
            let packet = if FRAMING {
                self.network
                    .process_packet(pkt.data, id, registry, &mut Framing(decoder))
                    .map_err(|e| ReadError::Replay(structural(e)))
            } else {
                decoder.begin(pkt.time_ms, self.packets);
                self.network
                    .process_packet(pkt.data, id, registry, decoder)
                    .map_err(packet_error)
            };
            if let Err(error) = packet {
                delivery = Err(error);
                return;
            }
            self.packets += 1;
            if !FRAMING && decoder.mode.rows() {
                decoder.buffers.end_block(registry);
                // Contextual and combat projections have run on the live
                // block. Complete-packet readers fill only remaining cells.
                if let Some(tables) = &mut self.tables {
                    tables.packet(
                        registry,
                        &decoder.buffers.actors,
                        &mut decoder.buffers.fields,
                    );
                }
                delivery = target
                    .packet(&mut decoder.buffers, registry, decoder.checkpoint)
                    .map_err(ReadError::Consumer);
            }
        });

        // A visitor stop is immediate. Table errors are deliberately deferred
        // until the frame walker has verified the remainder of this chunk.
        if !target.deferred() && matches!(delivery, Err(ReadError::Consumer(_))) {
            return delivery;
        }
        let result = walk.map_err(Fault::from)?;
        delivery?;
        self.frames = self
            .frames
            .checked_add(result.frames)
            .ok_or_else(|| overflow("frame count"))?;
        self.skips.absorb(result.skipped);
        self.non_finite += u64::from(result.non_finite_times);
        if let Some(times) = result.frame_times {
            self.times = Some(self.times.map_or(times, |old| old.union(times)));
        }
        Ok(())
    }

    pub fn finish<E>(mut self, target: &mut Target<'_, E>) -> Result<Completed, ReadError<E>> {
        let mut decoder = self.decoder;
        #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
        if let Some(mut queue) = decoder.movement_queue.take() {
            queue.flush();
        }
        if decoder.mode == Mode::Framing {
            self.network.finish();
        } else {
            decoder.begin(0, self.packets);
            self.network
                .finish_with_sink(&self.registry, &mut decoder)
                .map_err(Fault::from)?;
            if decoder.mode.rows() && !decoder.buffers.partials.is_empty() {
                target
                    .packet(&mut decoder.buffers, &self.registry, decoder.checkpoint)
                    .map_err(ReadError::Consumer)?;
            }
        }
        let mut players: Vec<_> = decoder
            .players
            .into_iter()
            .filter(|(_, identity)| identity.subject.is_some())
            .collect();
        players.sort_unstable_by_key(|(id, _)| *id);
        Ok(Completed {
            registry: self.registry,
            network: self.network.into_stats(),
            packets: self.packets,
            frames: self.frames,
            skips: self.skips,
            times: self.times,
            non_finite: self.non_finite,
            moves: decoder.moves,
            partials: decoder.partials,
            decode: decoder.stats,
            wire: decoder.buffers.capture.map(|capture| capture.into_counts()),
            lines: decoder.lines,
            failures: decoder.failures.unwrap_or_default(),
            players,
        })
    }
}

fn overflow(counter: &'static str) -> Fault {
    FrameError::CountOverflow { counter }.into()
}

fn packet_error<E>(error: ReadError<Limit>) -> ReadError<E> {
    match error {
        ReadError::Replay(fault) => ReadError::Replay(fault),
        ReadError::Consumer(error) => ReadError::Replay(error.into()),
        ReadError::InputLimit { limit } => ReadError::InputLimit { limit },
    }
}

#[cfg(test)]
mod tests;
