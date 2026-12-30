#![forbid(unsafe_code)]

use super::{Decoder, FAILURE_LINES, Limit, Mode, Resolver};
use std::sync::Arc;
use vrf_net::{ActorChannelState, BlockDecision, ContentBlockContext, ContentBlockHeader};
use vrf_records::{ActorRecord, CheckpointBlockRecord, Registry};

/// All three columns are either present or null, including after narrowing.
fn columns(value: Option<[f32; 3]>) -> [Option<f32>; 3] {
    value
        .filter(|v| v.iter().all(|x| x.is_finite()))
        .map_or([None; 3], |v| v.map(Some))
}

impl Decoder<'_> {
    pub(super) fn open(&mut self, registry: &Registry, open: &ActorChannelState) {
        self.stats.actor_opens += 1;
        let channel = open.channel_index;
        let actor = open.actor_net_guid.0;
        self.resolver.open(channel, actor, open.archetype_net_guid);
        if !self.mode.rows() {
            return;
        }

        let (class_path, archetype_path) =
            Resolver::actor_paths(registry, &mut self.names, Some(open.archetype_net_guid.0));
        let narrow = |v: [f64; 3]| v.map(|x| x as f32);
        let [spawn_x, spawn_y, spawn_z] = columns(open.spawn_location.map(narrow));
        let [spawn_vx, spawn_vy, spawn_vz] = columns(open.spawn_velocity.map(narrow));
        let [spawn_pitch, spawn_yaw, spawn_roll] = columns(open.spawn_rotation);
        self.buffers.actors.push(ActorRecord {
            time_ms: self.stamp.time_ms,
            packet_id: self.stamp.packet,
            channel_index: channel,
            actor_net_guid: actor,
            class_path,
            archetype_path,
            spawn_x,
            spawn_y,
            spawn_z,
            spawn_pitch,
            spawn_yaw,
            spawn_roll,
            spawn_vx,
            spawn_vy,
            spawn_vz,
            event: "open",
        });
    }

    pub(super) fn close(&mut self, registry: &Registry, channel: u32, actor: u32, dormant: bool) {
        self.stats.actor_closes += 1;
        if self.mode.rows() {
            let guid = self.resolver.archetype(channel, actor);
            let (class_path, archetype_path) =
                Resolver::actor_paths(registry, &mut self.names, guid);
            self.buffers.actors.push(ActorRecord {
                time_ms: self.stamp.time_ms,
                packet_id: self.stamp.packet,
                channel_index: channel,
                actor_net_guid: actor,
                class_path,
                archetype_path,
                event: if dormant { "dormant" } else { "close" },
                ..Default::default()
            });
        }
        if !dormant {
            self.resolver.retire(channel);
        }
    }

    pub(super) fn actor_class(&mut self, registry: &Registry) -> Option<Arc<str>> {
        let guid = self
            .resolver
            .archetype(self.stamp.channel, self.stamp.actor);
        Resolver::actor_paths(registry, &mut self.names, guid).0
    }

    #[inline]
    pub(super) fn frame_block(
        &mut self,
        registry: &Registry,
        ctx: &ContentBlockContext,
        h: &ContentBlockHeader,
    ) -> BlockDecision {
        // Validation only needs the width to walk an RPC, and the object
        // GUID to classify a property tail. Resolve names lazily on failure.
        if h.has_rep_layout {
            self.stamp.object = (!h.is_actor).then_some(h.object_net_guid.0);
            if self.lines.len() < FAILURE_LINES {
                self.pending_block = Some(self.resolver.key(ctx, h));
            }
            return BlockDecision::Continue;
        }
        let key = self.resolver.key(ctx, h);
        if self.lines.len() < FAILURE_LINES {
            self.pending_block = Some(key);
        }
        let (count, _) = self
            .resolver
            .resolve(registry, &mut self.names, key, |b| b.functions);
        BlockDecision::FunctionCount(count)
    }

    #[inline]
    pub(super) fn start_block(
        &mut self,
        registry: &Registry,
        ctx: &ContentBlockContext,
        h: &ContentBlockHeader,
        bit_count: u32,
    ) -> Result<BlockDecision, Limit> {
        self.stats.content_blocks += 1;
        if !self.mode.rows() && bit_count == 0 {
            // Empty blocks have neither fields nor failure evidence. Only
            // row-producing sinks can observe their resolver cache effects.
            return Ok(BlockDecision::Continue);
        }
        // Zero is an on-wire object identifier. Only an actor has no object.
        self.stamp.object = (!h.is_actor).then_some(h.object_net_guid.0);
        if self.mode.rows() {
            if self.mode == Mode::Records {
                self.stamp.context = Some(*ctx);
            }
            self.stamp.channel = ctx.channel_index;
            self.stamp.actor = ctx.actor_net_guid.0;
        }
        let mut hit = false;
        if !h.is_deleted {
            self.buffers.end_block(registry);
            let key = self.resolver.key(ctx, h);
            (_, hit) = self
                .resolver
                .resolve(registry, &mut self.names, key, |next| {
                    self.binding.update(next);
                });
        }
        // Count-only passes never deliver or clear the per-packet buffers.
        // Their block count comes directly from content_blocks.
        if self.mode.rows() && self.checkpoint.is_some() {
            self.block_row(registry, h, hit)?;
        }
        Ok(if h.has_rep_layout || h.is_deleted {
            BlockDecision::Continue
        } else {
            BlockDecision::FunctionCount(self.binding.functions)
        })
    }

    fn block_row(
        &mut self,
        registry: &Registry,
        h: &ContentBlockHeader,
        hit: bool,
    ) -> Result<(), Limit> {
        let Some(checkpoint) = self.checkpoint else {
            return Ok(());
        };
        let actor = self.stamp.actor;
        let object = self.stamp.object;
        let class = h.has_class_net_guid.then_some(h.class_net_guid.0);
        let archetype = if h.is_actor {
            self.resolver.archetype(self.stamp.channel, actor)
        } else {
            None
        };
        let path = |guid| registry.get_path_arc_by_guid(guid);
        let outer = |guid| registry.get_outer_path_arc(guid);
        let (group, source, functions, width_source) = if h.is_deleted {
            (
                self.names.get("<not-resolved:deleted>"),
                "not_resolved_deleted",
                0,
                "not_applicable_deleted",
            )
        } else {
            (
                self.binding.path.clone(),
                self.binding.source,
                self.binding.functions,
                self.binding.width_source,
            )
        };
        let block_index = u32::try_from(self.stats.content_blocks - 1)
            .map_err(|_| Limit::CheckpointBlocks(self.stats.content_blocks as usize))?;
        self.buffers.blocks.push(CheckpointBlockRecord {
            checkpoint: checkpoint.identity.clone(),
            block_index,
            time_ms: self.stamp.time_ms,
            packet_id: self.stamp.packet,
            channel_index: self.stamp.channel,
            actor_net_guid: actor,
            object_net_guid: object,
            class_net_guid: class,
            outer_net_guid: Some(h.outer_net_guid.0),
            has_rep_layout: h.has_rep_layout,
            is_actor: h.is_actor,
            is_deleted: h.is_deleted,
            is_stably_named: h.is_stably_named,
            delete_flags: h.delete_flags,
            resolved_group_path: group,
            group_resolution_source: source,
            group_declared: !h.is_deleted && self.binding.index.is_some(),
            resolution_memo_hit: hit,
            function_count: functions,
            function_count_source: width_source,
            actor_archetype_path: archetype.and_then(path),
            actor_archetype_outer_path: archetype.and_then(outer),
            actor_guid_path: path(actor),
            class_guid_path: class.and_then(path),
            object_guid_path: object.and_then(path),
            object_outer_path: object.and_then(outer),
            field_row_start: self.field_offset + self.stats.fields_emitted,
            field_row_count: 0,
        });
        Ok(())
    }
}
